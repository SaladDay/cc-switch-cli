//! Deterministic shrinking property-based tests for fixed bug families.
//!
//! Zero external proptest/quickcheck dependencies: uses an explicit SplitMix64 PRNG
//! and greedy delta-shrinking so every failing property prints its seed, case index,
//! and minimal counterexample deterministically.

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

use crate::config::resolve_existing_or_new_child_path;
use crate::database::Database;
use crate::i18n::Language;
use crate::proxy::circuit_breaker::{CircuitBreaker, CircuitBreakerConfig, CircuitState};
use crate::proxy::copilot_optimizer::classify_request;
use crate::proxy::sse::{iter_sse_blocks, strip_sse_field, take_sse_block, SseBuffer};
use crate::proxy::thinking_budget_rectifier::{
    rectify_thinking_budget, should_rectify_thinking_budget, should_rectify_thinking_disabled,
};
use crate::proxy::types::RectifierConfig;
use crate::proxy::usage::calculator::{CostCalculator, ModelPricing};
use crate::proxy::usage::parser::TokenUsage;
use crate::services::usage_stats::{
    clean_model_id_for_pricing, effective_usage_log_filter, find_model_pricing_row,
    find_model_pricing_row_uncached, is_placeholder_pricing_model,
    SESSION_PROXY_DEDUP_WINDOW_SECONDS,
};
use crate::session_manager::providers::utils::{
    build_snippet, parse_timestamp_to_ms, truncate_summary, SNIPPET_MAX_CHARS,
};
use rusqlite::params;
use rust_decimal::Decimal;
use serde_json::{json, Value};

#[derive(Clone, Debug)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_usize(&mut self, max_inclusive: usize) -> usize {
        if max_inclusive == 0 {
            return 0;
        }
        (self.next_u64() % (max_inclusive as u64 + 1)) as usize
    }

    fn gen_u64(&mut self, min_inclusive: u64, max_inclusive: u64) -> u64 {
        if min_inclusive >= max_inclusive {
            return min_inclusive;
        }
        let span = max_inclusive - min_inclusive + 1;
        min_inclusive + (self.next_u64() % span)
    }

    fn gen_i64(&mut self, min_inclusive: i64, max_inclusive: i64) -> i64 {
        if min_inclusive >= max_inclusive {
            return min_inclusive;
        }
        let span = (max_inclusive as i128 - min_inclusive as i128 + 1) as u64;
        (min_inclusive as i128 + (self.next_u64() % span) as i128) as i64
    }

    fn gen_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn choose<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.gen_usize(slice.len() - 1)]
    }

    fn gen_utf8_token(&mut self) -> &'static str {
        const TOKENS: &[&str] = &[
            "a", " ", ":", "  ", "data:", "event:", "id:", "\n", "\r", "\r\n", "\n\n", "\r\n\r\n",
            "\r\r", "中", "文", "🚀", "é", "0", "9", "{", "}", "\"", "/", "-", "_", "@", "[1m]",
            "claude-", "gpt-", "unknown",
        ];
        *self.choose::<&'static str>(TOKENS)
    }

    fn gen_mixed_string(&mut self, max_tokens: usize) -> String {
        let len = self.gen_usize(max_tokens);
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(self.gen_utf8_token());
        }
        s
    }
}

trait Shrink: Sized + Clone + Debug {
    fn candidates(&self) -> Vec<Self>;
}

impl Shrink for u64 {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        if *self == 0 {
            return out;
        }
        out.push(0);
        if *self > 1 {
            out.push(*self / 2);
            out.push(*self - 1);
        }
        out
    }
}

impl Shrink for usize {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        if *self == 0 {
            return out;
        }
        out.push(0);
        if *self > 1 {
            out.push(*self / 2);
            out.push(*self - 1);
        }
        out
    }
}

impl Shrink for i64 {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        if *self == 0 {
            return out;
        }
        out.push(0);
        if *self < 0 {
            if let Some(pos) = self.checked_neg() {
                out.push(pos);
            }
            out.push(*self / 2);
            out.push(*self + 1);
        } else {
            out.push(*self / 2);
            out.push(*self - 1);
        }
        out
    }
}

impl Shrink for bool {
    fn candidates(&self) -> Vec<Self> {
        if *self {
            vec![false]
        } else {
            Vec::new()
        }
    }
}

impl Shrink for String {
    fn candidates(&self) -> Vec<Self> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out = vec![String::new()];
        let boundaries: Vec<usize> = self.char_indices().map(|(i, _)| i).collect();
        let n = boundaries.len();
        if n > 1 {
            let mid = boundaries[n / 2];
            out.push(self[..mid].to_string());
            out.push(self[mid..].to_string());
            for &idx in boundaries.iter().take(6) {
                let next_idx = self[idx..]
                    .chars()
                    .next()
                    .map(|ch| idx + ch.len_utf8())
                    .unwrap_or(self.len());
                let mut trimmed = String::with_capacity(self.len());
                trimmed.push_str(&self[..idx]);
                trimmed.push_str(&self[next_idx..]);
                out.push(trimmed);
            }
        }
        out
    }
}

impl<T: Shrink> Shrink for Vec<T> {
    fn candidates(&self) -> Vec<Self> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.len() > 1 {
            let mid = self.len() / 2;
            out.push(self[..mid].to_vec());
            out.push(self[mid..].to_vec());
        }
        for i in 0..self.len().min(8) {
            let mut removed = self.clone();
            removed.remove(i);
            out.push(removed);
        }
        for i in 0..self.len().min(4) {
            for cand in self[i].candidates().into_iter().take(2) {
                let mut mutated = self.clone();
                mutated[i] = cand;
                out.push(mutated);
            }
        }
        out
    }
}

impl<A: Shrink, B: Shrink> Shrink for (A, B) {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.candidates().into_iter().take(4) {
            out.push((a, self.1.clone()));
        }
        for b in self.1.candidates().into_iter().take(4) {
            out.push((self.0.clone(), b));
        }
        out
    }
}

impl<A: Shrink, B: Shrink, C: Shrink> Shrink for (A, B, C) {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.candidates().into_iter().take(3) {
            out.push((a, self.1.clone(), self.2.clone()));
        }
        for b in self.1.candidates().into_iter().take(3) {
            out.push((self.0.clone(), b, self.2.clone()));
        }
        for c in self.2.candidates().into_iter().take(3) {
            out.push((self.0.clone(), self.1.clone(), c));
        }
        out
    }
}

impl<A: Shrink, B: Shrink, C: Shrink, D: Shrink> Shrink for (A, B, C, D) {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.candidates().into_iter().take(2) {
            out.push((a, self.1.clone(), self.2.clone(), self.3.clone()));
        }
        for b in self.1.candidates().into_iter().take(2) {
            out.push((self.0.clone(), b, self.2.clone(), self.3.clone()));
        }
        for c in self.2.candidates().into_iter().take(2) {
            out.push((self.0.clone(), self.1.clone(), c, self.3.clone()));
        }
        for d in self.3.candidates().into_iter().take(2) {
            out.push((self.0.clone(), self.1.clone(), self.2.clone(), d));
        }
        out
    }
}

fn shrink_minimal<T: Shrink>(initial: T, prop: &mut impl FnMut(&T) -> Result<(), String>) -> T {
    let mut current = initial;
    for _ in 0..64 {
        let mut improved = false;
        for cand in current.candidates() {
            if prop(&cand).is_err() {
                current = cand;
                improved = true;
                break;
            }
        }
        if !improved {
            break;
        }
    }
    current
}

fn forall<T: Shrink>(
    name: &str,
    seed: u64,
    cases: usize,
    mut gen: impl FnMut(&mut SplitMix64) -> T,
    mut prop: impl FnMut(&T) -> Result<(), String>,
) {
    let mut rng = SplitMix64::new(seed);
    for case_idx in 0..cases {
        let input = gen(&mut rng);
        if let Err(err) = prop(&input) {
            let shrunk = shrink_minimal(input.clone(), &mut prop);
            let shrunk_err = prop(&shrunk).err().unwrap_or(err);
            panic!(
                "property `{name}` failed at case {case_idx}/{cases} (seed={seed:#x}): {shrunk_err}\n  minimal counterexample: {shrunk:?}\n  initial counterexample: {input:?}"
            );
        }
    }
}

fn forall_async<T: Shrink, Fut>(
    rt: &tokio::runtime::Runtime,
    name: &str,
    seed: u64,
    cases: usize,
    gen: impl FnMut(&mut SplitMix64) -> T,
    mut prop: impl FnMut(&T) -> Fut,
) where
    Fut: std::future::Future<Output = Result<(), String>>,
{
    forall(name, seed, cases, gen, |input| rt.block_on(prop(input)));
}

#[test]
fn shrinker_minimizes_counterexample() {
    let mut current = (vec![9u64, 42, 7, 13, 19], 100u64);
    current = shrink_minimal(current, &mut |(xs, k)| {
        if xs.len() >= 2 && xs.contains(&42) && *k >= 10 {
            Err("deliberate failure".to_string())
        } else {
            Ok(())
        }
    });
    assert_eq!(current.0.len(), 2);
    assert!(current.0.contains(&42));
    assert_eq!(current.1, 10);
}

#[test]
fn prop_sse_buffer_chunk_split_invariance() {
    forall(
        "sse_buffer_chunk_split_invariance",
        0x55E0_0001,
        160,
        |rng| {
            let events = rng.gen_usize(6) + 1;
            let mut stream = String::new();
            for _ in 0..events {
                let mut payload = String::new();
                let chunks = rng.gen_usize(4) + 1;
                for _ in 0..chunks {
                    let tok =
                        rng.choose(&["data: 中文", "event: msg", "line🚀", "id: 1", "{\"a\":1}"]);
                    payload.push_str(tok);
                    payload.push_str(*rng.choose(&["\n", "\r\n", "\r"]));
                }
                let delim = *rng.choose(&["\n\n", "\r\n\r\n", "\r\r"]);
                // Avoid double CR merging across tail boundary inside the test generator itself
                while payload.ends_with('\r') || payload.ends_with('\n') {
                    payload.pop();
                }
                if payload.is_empty() {
                    payload.push_str("data: ok");
                }
                stream.push_str(&payload);
                stream.push_str(delim);
            }
            if rng.gen_bool() {
                stream.push_str("data: incomplete");
                if rng.gen_bool() {
                    stream.push_str("中文");
                }
            }
            let mut cuts = Vec::new();
            let cut_count = rng.gen_usize(12);
            for _ in 0..cut_count {
                cuts.push(rng.gen_u64(0, stream.len() as u64));
            }
            (stream, cuts)
        },
        |(stream, cuts)| {
            let mut whole = SseBuffer::new();
            whole.push_bytes(stream.as_bytes());
            let mut expected_blocks = Vec::new();
            while let Some(b) = whole.next_block() {
                expected_blocks.push(b.to_string());
            }
            let expected_tail = whole.take_tail();

            let mut sorted_cuts: Vec<usize> = cuts
                .iter()
                .map(|&c| (c as usize).min(stream.len()))
                .collect();
            sorted_cuts.sort_unstable();
            sorted_cuts.dedup();

            let mut chunked = SseBuffer::new();
            let mut actual_blocks = Vec::new();
            let bytes = stream.as_bytes();
            let mut prev = 0;
            for cut in sorted_cuts {
                if cut > prev {
                    chunked.push_bytes(&bytes[prev..cut]);
                    while let Some(b) = chunked.next_block() {
                        actual_blocks.push(b.to_string());
                    }
                    prev = cut;
                }
            }
            chunked.push_bytes(&bytes[prev..]);
            while let Some(b) = chunked.next_block() {
                actual_blocks.push(b.to_string());
            }
            let actual_tail = chunked.take_tail();

            if expected_blocks != actual_blocks {
                return Err(format!(
                    "blocks mismatch: expected {expected_blocks:?}, got {actual_blocks:?}"
                ));
            }
            if expected_tail != actual_tail {
                return Err(format!(
                    "tail mismatch: expected {expected_tail:?}, got {actual_tail:?}"
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_sse_buffer_oversized_memory_bound() {
    forall(
        "sse_buffer_oversized_memory_bound",
        0x55E0_0002,
        128,
        |rng| {
            let limit = rng.gen_u64(32, 256);
            let big_len = limit + rng.gen_u64(16, 512);
            let chunk_size = rng.gen_u64(5, 64);
            let delim = rng.choose(&["\n\n", "\r\n\r\n", "\r\r"]).to_string();
            (limit, big_len, chunk_size, delim)
        },
        |&(limit, big_len, chunk_size, ref delim)| {
            let limit = (limit as usize).max(16);
            let chunk_size = (chunk_size as usize).max(1);
            let mut sse = SseBuffer::with_max_pending_bytes(limit);
            let mut payload = format!("data: {}", "x".repeat(big_len as usize));
            payload.push_str(delim);
            payload.push_str("data: recovered\n\n");

            let bytes = payload.as_bytes();
            for chunk in bytes.chunks(chunk_size) {
                sse.push_bytes(chunk);
                if sse.pending().len() > limit {
                    return Err(format!(
                        "pending bytes {} exceeded limit {limit}",
                        sse.pending().len()
                    ));
                }
            }

            let mut blocks = Vec::new();
            while let Some(b) = sse.next_block() {
                blocks.push(b.to_string());
            }
            if sse.dropped_oversized_events() < 1 {
                return Err("expected at least one dropped oversized event".to_string());
            }
            if blocks != vec!["data: recovered".to_string()] {
                return Err(format!("expected recovered block, got {blocks:?}"));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_iter_sse_blocks_matches_take_sse_block() {
    forall(
        "iter_sse_blocks_matches_take_sse_block",
        0x55E0_0003,
        160,
        |rng| rng.gen_mixed_string(20),
        |input| {
            let mut cloned_iter = iter_sse_blocks(input);
            let mut zero_copy_blocks = Vec::new();
            while let Some(block) = cloned_iter.next() {
                zero_copy_blocks.push(block.to_string());
            }
            let zero_copy_rem = cloned_iter.remainder().to_string();

            let mut owned = input.clone();
            let mut legacy_blocks = Vec::new();
            while let Some(block) = take_sse_block(&mut owned) {
                legacy_blocks.push(block);
            }

            if zero_copy_blocks != legacy_blocks || zero_copy_rem != owned {
                return Err(format!(
                    "iter_sse_blocks diverged from take_sse_block: {zero_copy_blocks:?}/{zero_copy_rem:?} vs {legacy_blocks:?}/{owned:?}"
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_strip_sse_field_colon_and_single_space_rule() {
    forall(
        "strip_sse_field_colon_and_single_space_rule",
        0x55E0_0004,
        160,
        |rng| {
            let field = (*rng.choose(&["data", "event", "id", "retry"])).to_string();
            let has_colon = rng.gen_bool();
            let spaces = rng.gen_usize(3);
            let payload = rng.gen_mixed_string(8);
            (field, has_colon, spaces, payload)
        },
        |(field, has_colon, spaces, payload)| {
            let mut line = field.clone();
            if *has_colon {
                line.push(':');
            }
            line.push_str(&" ".repeat(*spaces));
            line.push_str(payload);

            let got = strip_sse_field(&line, field);
            if !*has_colon {
                if !(*spaces == 0 && payload.starts_with(':')) && got.is_some() {
                    return Err(format!(
                        "unexpected match without colon: {line:?} -> {got:?}"
                    ));
                }
                return Ok(());
            }
            let after_colon = &line[field.len() + 1..];
            let expected = after_colon.strip_prefix(' ').unwrap_or(after_colon);
            if got != Some(expected) {
                return Err(format!("expected Some({expected:?}), got {got:?}"));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_codex_adjusted_input_tokens_saturation() {
    forall(
        "codex_adjusted_input_tokens_saturation",
        0xC0DE_0005,
        160,
        |rng| {
            let raw = rng.gen_u64(0, 1_000_000);
            let cr = rng.gen_u64(0, 1_500_000);
            let cw = rng.gen_u64(0, 1_500_000);
            let out = rng.gen_u64(0, 500_000);
            (vec![raw, cr, cw], out)
        },
        |(buckets, output)| {
            let raw_input = buckets[0] as u32;
            let cache_read = buckets[1] as u32;
            let cache_write = buckets[2] as u32;
            let output_tokens = *output as u32;

            let body = json!({
                "model": "gpt-5.4",
                "usage": {
                    "input_tokens": raw_input,
                    "output_tokens": output_tokens,
                    "input_tokens_details": {
                        "cached_tokens": cache_read,
                        "cache_write_tokens": cache_write
                    }
                }
            });
            let parsed = TokenUsage::from_codex_response_adjusted(&body)
                .ok_or_else(|| "expected Some(TokenUsage)".to_string())?;
            let expected_adj = raw_input
                .saturating_sub(cache_read)
                .saturating_sub(cache_write);
            if parsed.input_tokens != expected_adj {
                return Err(format!(
                    "expected adjusted input {expected_adj}, got {}",
                    parsed.input_tokens
                ));
            }
            if parsed.input_tokens > raw_input {
                return Err("adjusted input exceeded raw input".to_string());
            }
            let any_nonzero =
                parsed.input_tokens > 0 || output_tokens > 0 || cache_read > 0 || cache_write > 0;
            if parsed.has_billable_tokens() != any_nonzero {
                return Err(format!(
                    "has_billable_tokens mismatch: got {}, expected {any_nonzero}",
                    parsed.has_billable_tokens()
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_cost_calculator_non_negative_and_monotone() {
    forall(
        "cost_calculator_non_negative_and_monotone",
        0xC057_0006,
        160,
        |rng| {
            let tokens = vec![
                rng.gen_u64(0, 200_000),
                rng.gen_u64(0, 50_000),
                rng.gen_u64(0, 250_000),
                rng.gen_u64(0, 100_000),
            ];
            let m1_milli = rng.gen_u64(0, 5000);
            let m2_delta = rng.gen_u64(0, 5000);
            (tokens, m1_milli, m2_delta)
        },
        |(tokens, m1_milli, m2_delta)| {
            let usage = TokenUsage {
                input_tokens: tokens[0] as u32,
                output_tokens: tokens[1] as u32,
                cache_read_tokens: tokens[2] as u32,
                cache_creation_tokens: tokens[3] as u32,
                model: None,
                message_id: None,
            };
            let pricing = ModelPricing::from_strings("3.00", "15.00", "0.30", "3.75")
                .map_err(|e| e.to_string())?;
            let m1 = Decimal::new(*m1_milli as i64, 3);
            let m2 = Decimal::new((*m1_milli + *m2_delta) as i64, 3);

            let claude1 = CostCalculator::calculate_for_app("claude", &usage, &pricing, m1);
            let codex1 = CostCalculator::calculate_for_app("codex", &usage, &pricing, m1);
            let gemini1 = CostCalculator::calculate_for_app("gemini", &usage, &pricing, m1);
            let claude2 = CostCalculator::calculate_for_app("claude", &usage, &pricing, m2);

            for (label, c) in [
                ("claude", &claude1),
                ("codex", &codex1),
                ("gemini", &gemini1),
            ] {
                if c.input_cost < Decimal::ZERO
                    || c.output_cost < Decimal::ZERO
                    || c.cache_read_cost < Decimal::ZERO
                    || c.cache_creation_cost < Decimal::ZERO
                    || c.total_cost < Decimal::ZERO
                {
                    return Err(format!("negative cost component in {label}: {c:?}"));
                }
            }
            if codex1.input_cost > claude1.input_cost || gemini1.input_cost > claude1.input_cost {
                return Err(
                    "cache-inclusive app input cost exceeded fresh claude input cost".into(),
                );
            }
            if claude1.total_cost > claude2.total_cost {
                return Err(format!(
                    "cost decreased when multiplier rose: {} > {}",
                    claude1.total_cost, claude2.total_cost
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_thinking_budget_rectifier_postconditions() {
    forall(
        "thinking_budget_rectifier_postconditions",
        0x7814_0007,
        160,
        |rng| {
            let kind =
                (*rng.choose(&["adaptive", "enabled", "disabled", "none", "nonobj"])).to_string();
            let has_max = rng.gen_bool();
            let max_tokens = rng.gen_u64(0, 128_000);
            let budget = rng.gen_u64(0, 64_000);
            (kind, has_max, (max_tokens, budget))
        },
        |(kind, has_max, (max_tokens, budget))| {
            let mut body = json!({});
            if *has_max {
                body["max_tokens"] = json!(max_tokens);
            }
            match kind.as_str() {
                "adaptive" | "enabled" | "disabled" => {
                    body["thinking"] = json!({ "type": kind, "budget_tokens": budget });
                }
                "nonobj" => {
                    body["thinking"] = json!("invalid");
                }
                _ => {}
            }

            let original = body.clone();
            let first = rectify_thinking_budget(&mut body);
            if kind == "adaptive" {
                if first.applied || body != original {
                    return Err("adaptive thinking must remain untouched".to_string());
                }
                return Ok(());
            }

            if first.after.thinking_type.as_deref() != Some("enabled") {
                return Err(format!(
                    "expected enabled, got {:?}",
                    first.after.thinking_type
                ));
            }
            if first.after.thinking_budget_tokens != Some(32000) {
                return Err(format!(
                    "expected budget 32000, got {:?}",
                    first.after.thinking_budget_tokens
                ));
            }
            let max_after = first
                .after
                .max_tokens
                .ok_or_else(|| "missing max_tokens after rectification".to_string())?;
            if max_after <= 32000 {
                return Err(format!("max_tokens {max_after} not strictly > 32000"));
            }

            let second = rectify_thinking_budget(&mut body);
            if second.applied {
                return Err("rectify_thinking_budget was not idempotent".to_string());
            }
            Ok(())
        },
    );
}

#[test]
fn prop_thinking_budget_should_rectify_respects_config_flags() {
    forall(
        "thinking_budget_should_rectify_respects_config_flags",
        0x7814_0008,
        128,
        |rng| {
            let enabled = rng.gen_bool();
            let req_budget = rng.gen_bool();
            let has_msg = rng.gen_bool();
            let msg = if rng.gen_bool() {
                "THINKING.BUDGET_TOKENS: Input should be >= 1024"
            } else {
                "thinking mode disabled is not allowed"
            }
            .to_string();
            (enabled, req_budget, (has_msg, msg))
        },
        |(enabled, req_budget, (has_msg, msg))| {
            let cfg = RectifierConfig {
                enabled: *enabled,
                request_thinking_signature: true,
                request_thinking_budget: *req_budget,
            };
            let opt_msg = has_msg.then_some(msg.as_str());
            let b1 = should_rectify_thinking_budget(opt_msg, &cfg);
            let b2 = should_rectify_thinking_disabled(opt_msg, &cfg);
            if !*enabled || !*req_budget || !*has_msg {
                if b1 || b2 {
                    return Err("rectifier triggered when disabled or without error message".into());
                }
            }
            if *enabled && *req_budget && *has_msg {
                let lower = msg.to_lowercase();
                if b1 != should_rectify_thinking_budget(Some(&lower), &cfg)
                    || b2 != should_rectify_thinking_disabled(Some(&lower), &cfg)
                {
                    return Err("rectifier error matching is not case-insensitive".into());
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_copilot_classify_tool_result_is_agent() {
    forall(
        "copilot_classify_tool_result_is_agent",
        0xC091_0009,
        128,
        |rng| {
            let prefix_len = rng.gen_usize(3);
            let text_blocks = rng.gen_usize(3);
            let tool_pos = rng.gen_usize(text_blocks);
            let beta = rng.gen_bool();
            (prefix_len, text_blocks, (tool_pos, beta))
        },
        |(prefix_len, text_blocks, (tool_pos, beta))| {
            let mut messages = Vec::new();
            for i in 0..*prefix_len {
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                messages.push(json!({ "role": role, "content": "hi" }));
            }
            let mut blocks = Vec::new();
            for i in 0..=*text_blocks {
                if i == (*tool_pos).min(*text_blocks) {
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": "toolu_1",
                        "content": "ok"
                    }));
                }
                if i < *text_blocks {
                    blocks.push(json!({ "type": "text", "text": "follow-up hook text" }));
                }
            }
            messages.push(json!({ "role": "user", "content": blocks }));
            let body = json!({ "messages": messages });
            let cls = classify_request(&body, *beta, false, false);
            if cls.initiator != "agent" {
                return Err(format!("expected initiator=agent, got {}", cls.initiator));
            }
            if cls.is_warmup {
                return Err("tool_result agent continuation must not be warmup".into());
            }
            Ok(())
        },
    );
}

#[test]
fn prop_model_pricing_clean_idempotent_and_placeholder_guard() {
    forall(
        "model_pricing_clean_idempotent_and_placeholder_guard",
        0x981C_0010,
        160,
        |rng| {
            let prefix =
                (*rng.choose(&["", "anthropic/", "openai/", "vertex/", "a/b/"])).to_string();
            let base = rng.gen_mixed_string(6);
            let suffix = (*rng.choose(&["", "[1m]", "[1M]", ":thinking", "@20251001"])).to_string();
            (prefix, base, suffix)
        },
        |(prefix, base, suffix)| {
            let raw = format!("{prefix}{base}{suffix}");
            let once = clean_model_id_for_pricing(&raw);
            let twice = clean_model_id_for_pricing(&once);
            if once != twice {
                return Err(format!(
                    "clean not idempotent: {raw:?} -> {once:?} -> {twice:?}"
                ));
            }
            if once.ends_with("[1m]") || once.contains('@') {
                return Err(format!("unstripped token in cleaned id: {once:?}"));
            }
            for ph in ["", "   ", "unknown", "UNKNOWN", "Null", " none "] {
                if !is_placeholder_pricing_model(ph) {
                    return Err(format!("placeholder {ph:?} was not rejected"));
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_model_pricing_cache_coherence_under_random_mutations() {
    let models = ["prop-alpha", "prop-alpha-20260101", "prop-beta"];
    forall(
        "model_pricing_cache_coherence_under_random_mutations",
        0xCAC4_0011,
        48,
        |rng| {
            let step_count = rng.gen_usize(14) + 1;
            let mut ops = Vec::with_capacity(step_count);
            for _ in 0..step_count {
                let op_kind = rng.gen_usize(4);
                let model_idx = rng.gen_usize(models.len() - 1);
                let cost = rng.gen_u64(1, 50);
                ops.push((op_kind, model_idx, cost));
            }
            ops
        },
        |ops| {
            let db = Database::memory().map_err(|e| e.to_string())?;
            let conn = db.conn.lock().map_err(|e| e.to_string())?;

            for &(op_kind, model_idx, cost) in ops {
                let model = models[model_idx.min(models.len() - 1)];
                match op_kind % 5 {
                    0 => {
                        conn.execute(
                            "INSERT OR REPLACE INTO model_pricing (
                                model_id, display_name, input_cost_per_million,
                                output_cost_per_million, cache_read_cost_per_million,
                                cache_creation_cost_per_million
                             ) VALUES (?1, ?2, ?3, ?4, '0', '0')",
                            params![model, model, cost.to_string(), (cost * 2).to_string()],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    1 => {
                        conn.execute(
                            "UPDATE model_pricing SET input_cost_per_million = ?2 WHERE model_id = ?1",
                            params![model, cost.to_string()],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    2 => {
                        conn.execute("DELETE FROM model_pricing WHERE model_id = ?1", [model])
                            .map_err(|e| e.to_string())?;
                    }
                    3 => {
                        // SQLite OP_Clear truncate path!
                        conn.execute("DELETE FROM model_pricing", [])
                            .map_err(|e| e.to_string())?;
                    }
                    _ => {
                        conn.execute_batch("BEGIN").map_err(|e| e.to_string())?;
                        conn.execute(
                            "INSERT OR REPLACE INTO model_pricing (
                                model_id, display_name, input_cost_per_million,
                                output_cost_per_million, cache_read_cost_per_million,
                                cache_creation_cost_per_million
                             ) VALUES (?1, ?2, '999', '999', '0', '0')",
                            params![model, model],
                        )
                        .map_err(|e| e.to_string())?;
                        conn.execute_batch("ROLLBACK").map_err(|e| e.to_string())?;
                    }
                }

                for query in [
                    "prop-alpha",
                    "prop-alpha-20260101",
                    "prop-alpha-custom",
                    "prop-beta",
                ] {
                    let cached = find_model_pricing_row(&conn, query).map_err(|e| e.to_string())?;
                    let uncached =
                        find_model_pricing_row_uncached(&conn, query).map_err(|e| e.to_string())?;
                    if cached != uncached {
                        return Err(format!(
                            "cache divergence for {query}: cached={cached:?}, uncached={uncached:?}"
                        ));
                    }
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_effective_usage_log_filter_dedup_window_and_cache_creation_zero() {
    forall(
        "effective_usage_log_filter_dedup_window_and_cache_creation_zero",
        0xDED0_0012,
        64,
        |rng| {
            let source_idx = rng.gen_usize(3);
            let max_dt = SESSION_PROXY_DEDUP_WINDOW_SECONDS + 120;
            let dt = rng.gen_i64(-max_dt, max_dt);
            let status = if rng.gen_bool() { 200i64 } else { 500i64 };
            let cw_proxy = rng.gen_u64(0, 2) * 100;
            let cw_session = if rng.gen_bool() { 0 } else { cw_proxy + 50 };
            ((source_idx, dt), status, (cw_proxy, cw_session))
        },
        |((source_idx, dt), status, (cw_proxy, cw_session))| {
            let (app_type, data_source) = match source_idx % 4 {
                0 => ("claude", "session_log"),
                1 => ("codex", "codex_session"),
                2 => ("gemini", "gemini_session"),
                _ => ("opencode", "opencode_session"),
            };
            let db = Database::memory().map_err(|e| e.to_string())?;
            let conn = db.conn.lock().map_err(|e| e.to_string())?;
            let base_ts = 1_700_000_000i64;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, latency_ms, status_code, created_at, data_source
                 ) VALUES ('p1', 'prov1', ?1, 'claude-sonnet-4-6', 100, 50, 20, ?2, 10, ?3, ?4, 'proxy')",
                params![app_type, *cw_proxy as i64, *status, base_ts],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, latency_ms, status_code, created_at, data_source
                 ) VALUES ('s1', 'session:s1', ?1, 'claude-sonnet-4-6', 100, 50, 20, ?2, 0, 200, ?3, ?4)",
                params![app_type, *cw_session as i64, base_ts + *dt, data_source],
            )
            .map_err(|e| e.to_string())?;

            let filter = effective_usage_log_filter("l");
            let sql = format!(
                "SELECT COUNT(*) FROM proxy_request_logs l WHERE l.request_id = 's1' AND ({filter})"
            );
            let kept: i64 = conn
                .query_row(&sql, [], |row| row.get(0))
                .map_err(|e| e.to_string())?;

            let cw_match =
                *cw_proxy == *cw_session || (*cw_session == 0 && data_source != "session_log");
            let expected_suppressed = (200..300).contains(status)
                && dt.abs() <= SESSION_PROXY_DEDUP_WINDOW_SECONDS
                && cw_match;
            let expected_kept = if expected_suppressed { 0 } else { 1 };
            if kept != expected_kept {
                return Err(format!(
                    "dedup mismatch for app={app_type}, dt={dt}, status={status}, cw_proxy={cw_proxy}, cw_session={cw_session}: kept={kept}, expected={expected_kept}"
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_config_dir_rejects_parent_traversal_and_system_dirs() {
    forall(
        "config_dir_rejects_parent_traversal_and_system_dirs",
        0xC0F1_0013,
        64,
        |rng| {
            let prefix = (*rng.choose(&["/tmp/a", "/var/tmp", "rel", "./sub", "/etc"])).to_string();
            let mid = rng.gen_mixed_string(3).replace('\0', "");
            let suffix = (*rng.choose(&["cfg", ".cc-switch", "store"])).to_string();
            (prefix, mid, suffix)
        },
        |(prefix, mid, suffix)| {
            let traversal = PathBuf::from(prefix).join(mid).join("..").join(suffix);
            if resolve_existing_or_new_child_path(&traversal).is_ok() {
                return Err(format!(
                    "expected parent-traversal path {traversal:?} to be rejected"
                ));
            }
            #[cfg(unix)]
            for sys in ["/", "/bin", "/dev", "/etc", "/tmp", "/usr", "/var"] {
                let p = PathBuf::from(sys);
                if p.exists() && resolve_existing_or_new_child_path(&p).is_ok() {
                    return Err(format!("expected system directory {sys} to be rejected"));
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_language_from_code_total_and_deterministic() {
    forall(
        "language_from_code_total_and_deterministic",
        0x1A49_0014,
        160,
        |rng| rng.gen_mixed_string(8),
        |code| {
            let parsed = Language::from_code(code);
            let upper = Language::from_code(&code.to_ascii_uppercase());
            if parsed != upper {
                return Err(format!(
                    "Language::from_code not case-insensitive for {code:?}"
                ));
            }
            let expected = match code.to_lowercase().as_str() {
                "zh" | "zh-cn" | "zh-tw" | "chinese" => Language::Chinese,
                _ => Language::English,
            };
            if parsed != expected {
                return Err(format!("expected {expected:?}, got {parsed:?}"));
            }
            if Language::from_code(parsed.code()) != parsed {
                return Err("canonical round-trip failed".into());
            }
            Ok(())
        },
    );
}

#[test]
fn prop_circuit_breaker_half_open_single_probe_and_failure_reopens() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio current_thread runtime");

    forall_async(
        &rt,
        "circuit_breaker_half_open_single_probe_and_failure_reopens",
        0xCB00_0015,
        48,
        |rng| {
            let fail_thresh = rng.gen_u64(1, 5);
            let succ_thresh = rng.gen_u64(1, 4);
            let contenders = rng.gen_u64(2, 6);
            (fail_thresh, succ_thresh, contenders)
        },
        |&(fail_thresh, succ_thresh, contenders)| async move {
            let cb = Arc::new(CircuitBreaker::new(CircuitBreakerConfig {
                failure_threshold: fail_thresh as u32,
                success_threshold: succ_thresh as u32,
                timeout_seconds: 0,
                error_rate_threshold: 1.0,
                min_requests: 1000,
            }));

            for _ in 0..fail_thresh {
                cb.record_failure(false).await;
            }
            if cb.get_state().await != CircuitState::Open {
                return Err("expected Open after failure_threshold consecutive failures".into());
            }

            let mut results = Vec::with_capacity(contenders as usize);
            for _ in 0..contenders {
                results.push(cb.allow_request().await);
            }
            let granted = results.iter().filter(|r| r.allowed).count();
            let permits = results.iter().filter(|r| r.used_half_open_permit).count();
            if granted != 1 || permits != 1 {
                return Err(format!(
                    "expected exactly 1 half-open probe permit among {contenders}, got granted={granted}, permits={permits}"
                ));
            }

            // Releasing on failure must reopen and clear permit for next probe
            cb.record_failure(true).await;
            if cb.get_state().await != CircuitState::Open {
                return Err("half-open probe failure must transition back to Open".into());
            }

            let probe = cb.allow_request().await;
            if !probe.allowed || !probe.used_half_open_permit {
                return Err("expected fresh half-open probe after timeout=0 reopen".into());
            }
            cb.record_success(true).await;
            for _ in 1..succ_thresh {
                let next_probe = cb.allow_request().await;
                if !next_probe.allowed {
                    return Err("expected subsequent half-open permit after release".into());
                }
                cb.record_success(next_probe.used_half_open_permit).await;
            }
            if cb.get_state().await != CircuitState::Closed {
                return Err("expected Closed after success_threshold half-open successes".into());
            }
            Ok(())
        },
    );
}

#[test]
fn prop_session_manager_truncate_summary_and_build_snippet_utf8_safe() {
    forall(
        "session_manager_truncate_summary_and_build_snippet_utf8_safe",
        0x5E55_0016,
        160,
        |rng| {
            let text = rng.gen_mixed_string(18);
            let needle = rng.gen_mixed_string(3);
            let max_chars = rng.gen_usize(40);
            (text, needle, max_chars)
        },
        |(text, needle, max_chars)| {
            let max_chars = *max_chars;
            let summary = truncate_summary(text, max_chars);
            let trimmed = text.trim();
            if trimmed.is_empty() && !summary.is_empty() {
                return Err("empty trimmed text produced non-empty summary".into());
            }
            if trimmed.chars().count() <= max_chars && summary != trimmed {
                return Err("short summary altered unexpectedly".into());
            }
            if trimmed.chars().count() > max_chars && summary.chars().count() != max_chars + 3 {
                return Err(format!(
                    "truncated summary length {} != {}",
                    summary.chars().count(),
                    max_chars + 3
                ));
            }

            if let Some(snippet) = build_snippet(text, needle) {
                if snippet.chars().count() > SNIPPET_MAX_CHARS + 6 {
                    return Err(format!(
                        "snippet exceeded max char bound: {}",
                        snippet.chars().count()
                    ));
                }
            }

            let ts_val = Value::String(text.clone());
            let _ = parse_timestamp_to_ms(&ts_val);
            Ok(())
        },
    );
}
