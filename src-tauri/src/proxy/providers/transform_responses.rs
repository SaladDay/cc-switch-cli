use crate::proxy::{
    error::ProxyError,
    json_canonical::canonical_json_string,
    tool_media::{
        strip_and_clamp_media_from_tool_value, ToolMediaScope, TOOL_RESULT_MEDIA_ATTACHED_MARKER,
    },
};
use serde_json::{json, Value};

use super::reasoning_bridge::{
    anthropic_block_from_openai_reasoning_item, openai_reasoning_item_from_anthropic_block,
};

pub(crate) const TOOL_RESULT_ERROR_MARKER: &str = "[cc-switch:tool-result-error]";

fn anthropic_image_to_responses_part(block: &Value) -> Option<Value> {
    let source = block.get("source")?;
    match source.get("type").and_then(Value::as_str) {
        Some("url") => source
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
            .map(|url| json!({"type":"input_image","image_url":url})),
        Some("base64") | None => {
            let data = source.get("data").and_then(Value::as_str)?;
            if data.is_empty() {
                return None;
            }
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            Some(json!({
                "type":"input_image",
                "image_url":format!("data:{media_type};base64,{data}")
            }))
        }
        _ => None,
    }
}

fn anthropic_document_to_responses_part(block: &Value) -> Option<Value> {
    let source = block.get("source")?;
    let filename = block
        .get("title")
        .or_else(|| block.get("filename"))
        .and_then(Value::as_str)
        .unwrap_or("document.pdf");
    match source.get("type").and_then(Value::as_str) {
        Some("url") => source
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
            .map(|url| json!({"type":"input_file","file_url":url,"filename":filename})),
        Some("base64") => {
            let data = source.get("data").and_then(Value::as_str)?;
            if data.is_empty() {
                return None;
            }
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("application/pdf");
            Some(json!({
                "type":"input_file",
                "file_data":format!("data:{media_type};base64,{data}"),
                "filename":filename
            }))
        }
        _ => None,
    }
}

fn anthropic_tool_result_to_responses_output(block: &Value) -> Value {
    let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
    let content = block.get("content");

    if !is_error {
        if let Some(text @ Value::String(_)) = content {
            if let Some(output) = alternate_image_tool_result_to_responses(text) {
                return Value::Array(output);
            }
            return text.clone();
        }
    }

    let mut output = Vec::new();
    if is_error {
        output.push(json!({"type":"input_text","text":TOOL_RESULT_ERROR_MARKER}));
    }

    match content {
        Some(Value::String(text)) => {
            if let Some(mut alternate) =
                alternate_image_tool_result_to_responses(&Value::String(text.clone()))
            {
                output.append(&mut alternate);
            } else {
                output.push(json!({"type":"input_text","text":text}));
            }
        }
        Some(Value::Array(blocks)) => {
            for part in blocks {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            output.push(json!({"type":"input_text","text":text}));
                        }
                    }
                    Some("image") => {
                        if let Some(image) = anthropic_image_to_responses_part(part) {
                            output.push(image);
                        } else if let Some(mut alternate) =
                            alternate_image_tool_result_to_responses(part)
                        {
                            output.append(&mut alternate);
                        } else {
                            output.push(json!({
                                "type":"input_text",
                                "text":canonical_json_string(part)
                            }));
                        }
                    }
                    Some("document") => {
                        if let Some(file) = anthropic_document_to_responses_part(part) {
                            output.push(file);
                        } else {
                            output.push(json!({
                                "type":"input_text",
                                "text":canonical_json_string(part)
                            }));
                        }
                    }
                    _ => {
                        if let Some(mut alternate) = alternate_image_tool_result_to_responses(part)
                        {
                            output.append(&mut alternate);
                        } else {
                            output.push(json!({
                                "type":"input_text",
                                "text":canonical_json_string(part)
                            }));
                        }
                    }
                }
            }
        }
        Some(value) => {
            if let Some(mut alternate) = alternate_image_tool_result_to_responses(value) {
                output.append(&mut alternate);
            } else {
                output.push(json!({
                    "type":"input_text",
                    "text":canonical_json_string(value)
                }));
            }
        }
        None => {}
    }

    Value::Array(output)
}

fn alternate_image_tool_result_to_responses(value: &Value) -> Option<Vec<Value>> {
    let mut cleaned = value.clone();
    let replacement_block = json!({
        "type":"input_text",
        "text":TOOL_RESULT_MEDIA_ATTACHED_MARKER
    });
    let mut chat_media_parts = Vec::new();
    let replaced = strip_and_clamp_media_from_tool_value(
        &mut cleaned,
        &mut chat_media_parts,
        ToolMediaScope::ImagesOnly,
        &replacement_block,
        TOOL_RESULT_MEDIA_ATTACHED_MARKER,
    );
    if replaced == 0 {
        return None;
    }

    let mut output = Vec::new();
    append_sanitized_responses_tool_value(&cleaned, &mut output);
    output.extend(
        chat_media_parts
            .iter()
            .filter_map(responses_image_from_chat_media),
    );
    Some(output)
}

fn append_sanitized_responses_tool_value(value: &Value, output: &mut Vec<Value>) {
    match value {
        Value::String(text) if !text.is_empty() => {
            output.push(json!({"type":"input_text","text":text}));
        }
        Value::Array(parts) => {
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_text" | "output_text" | "text") => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            output.push(json!({"type":"input_text","text":text}));
                        }
                    }
                    _ => output.push(json!({
                        "type":"input_text",
                        "text":canonical_json_string(part)
                    })),
                }
            }
        }
        Value::Object(object)
            if matches!(
                object.get("type").and_then(Value::as_str),
                Some("input_text" | "output_text" | "text")
            ) =>
        {
            if let Some(text) = object.get("text").and_then(Value::as_str) {
                output.push(json!({"type":"input_text","text":text}));
            }
        }
        Value::Null | Value::String(_) => {}
        other => output.push(json!({
            "type":"input_text",
            "text":canonical_json_string(other)
        })),
    }
}

fn responses_image_from_chat_media(part: &Value) -> Option<Value> {
    let image_url = part
        .pointer("/image_url/url")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())?;
    let mut image = json!({
        "type":"input_image",
        "image_url":image_url
    });
    if let Some(detail) = part.pointer("/image_url/detail") {
        image["detail"] = detail.clone();
    }
    Some(image)
}

pub(crate) fn sanitize_anthropic_tool_use_input(name: &str, input: Value) -> Value {
    if name != "Read" {
        return input;
    }

    match input {
        Value::Object(mut object) => {
            if matches!(object.get("pages"), Some(Value::String(value)) if value.is_empty()) {
                object.remove("pages");
            }
            Value::Object(object)
        }
        other => other,
    }
}

pub(crate) fn sanitize_anthropic_tool_use_input_json(name: &str, raw: &str) -> String {
    if name != "Read" || raw.is_empty() {
        return raw.to_string();
    }

    let Ok(input) = serde_json::from_str::<Value>(raw) else {
        return raw.to_string();
    };

    serde_json::to_string(&sanitize_anthropic_tool_use_input(name, input))
        .unwrap_or_else(|_| raw.to_string())
}

pub fn anthropic_to_responses(
    body: Value,
    cache_key: Option<&str>,
    is_codex_oauth: bool,
    codex_fast_mode: bool,
) -> Result<Value, ProxyError> {
    let mut result = json!({});

    if let Some(model) = body.get("model").and_then(|m| m.as_str()) {
        result["model"] = json!(model);
    }

    if let Some(system) = body.get("system") {
        let instructions = if let Some(text) = system.as_str() {
            super::transform::strip_leading_anthropic_billing_header(text).to_string()
        } else if let Some(arr) = system.as_array() {
            arr.iter()
                .filter_map(|msg| msg.get("text").and_then(|t| t.as_str()))
                .map(super::transform::strip_leading_anthropic_billing_header)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            String::new()
        };

        if !instructions.is_empty() {
            result["instructions"] = json!(instructions);
        }
    }

    if let Some(msgs) = body.get("messages").and_then(|m| m.as_array()) {
        result["input"] = json!(convert_messages_to_input(msgs)?);
    }

    if let Some(v) = body.get("max_tokens") {
        result["max_output_tokens"] = v.clone();
    }
    if let Some(v) = body.get("temperature") {
        result["temperature"] = v.clone();
    }
    if let Some(v) = body.get("top_p") {
        result["top_p"] = v.clone();
    }
    if let Some(v) = body.get("stream") {
        result["stream"] = v.clone();
    }

    if let Some(model_name) = body.get("model").and_then(|m| m.as_str()) {
        if super::transform::supports_reasoning_effort(model_name) {
            if let Some(effort) = super::transform::resolve_reasoning_effort(&body) {
                result["reasoning"] = json!({ "effort": effort });
            }
        }
    }

    if let Some(tools) = body.get("tools").and_then(|t| t.as_array()) {
        let response_tools: Vec<Value> = tools
            .iter()
            .filter(|t| t.get("type").and_then(|v| v.as_str()) != Some("BatchTool"))
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                    "description": t.get("description"),
                    "parameters": super::transform::clean_schema(
                        t.get("input_schema").cloned().unwrap_or(json!({}))
                    )
                })
            })
            .collect();

        if !response_tools.is_empty() {
            result["tools"] = json!(response_tools);
        }
    }

    if let Some(v) = body.get("tool_choice") {
        result["tool_choice"] = map_tool_choice_to_responses(v);
    }

    if let Some(key) = cache_key {
        result["prompt_cache_key"] = json!(key);
    }

    if is_codex_oauth {
        result["store"] = json!(false);
        if codex_fast_mode {
            result["service_tier"] = json!("priority");
        }

        const REASONING_MARKER: &str = "reasoning.encrypted_content";
        let mut includes: Vec<Value> = body
            .get("include")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if !includes
            .iter()
            .any(|v| v.as_str() == Some(REASONING_MARKER))
        {
            includes.push(json!(REASONING_MARKER));
        }
        result["include"] = json!(includes);

        if let Some(obj) = result.as_object_mut() {
            obj.remove("max_output_tokens");
            obj.remove("temperature");
            obj.remove("top_p");
            obj.entry("instructions".to_string()).or_insert(json!(""));
            obj.entry("tools".to_string()).or_insert(json!([]));
            obj.entry("parallel_tool_calls".to_string())
                .or_insert(json!(false));
            obj.insert("stream".to_string(), json!(true));
        }
    }

    Ok(result)
}

fn map_tool_choice_to_responses(tool_choice: &Value) -> Value {
    match tool_choice {
        Value::String(_) => tool_choice.clone(),
        Value::Object(obj) => match obj.get("type").and_then(|t| t.as_str()) {
            Some("any") => json!("required"),
            Some("auto") => json!("auto"),
            Some("none") => json!("none"),
            Some("tool") => {
                let name = obj.get("name").and_then(|n| n.as_str()).unwrap_or("");
                json!({
                    "type": "function",
                    "name": name
                })
            }
            _ => tool_choice.clone(),
        },
        _ => tool_choice.clone(),
    }
}

pub(crate) fn map_responses_stop_reason(
    status: Option<&str>,
    has_tool_use: bool,
    incomplete_reason: Option<&str>,
) -> Option<&'static str> {
    status.map(|s| match s {
        "completed" => {
            if has_tool_use {
                "tool_use"
            } else {
                "end_turn"
            }
        }
        "incomplete" => {
            if matches!(
                incomplete_reason,
                Some("max_output_tokens") | Some("max_tokens")
            ) || incomplete_reason.is_none()
            {
                "max_tokens"
            } else {
                "end_turn"
            }
        }
        _ => "end_turn",
    })
}

pub(crate) fn build_anthropic_usage_from_responses(usage: Option<&Value>) -> Value {
    let u = match usage {
        Some(v) if !v.is_null() => v,
        _ => {
            return json!({
                "input_tokens": 0,
                "output_tokens": 0
            })
        }
    };

    let input = u
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .or_else(|| u.get("prompt_tokens").and_then(|v| v.as_u64()))
        .unwrap_or(0);
    let output = u
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .or_else(|| u.get("completion_tokens").and_then(|v| v.as_u64()))
        .unwrap_or(0);

    let mut result = json!({
        "input_tokens": input,
        "output_tokens": output
    });

    if let Some(cached) = u
        .pointer("/input_tokens_details/cached_tokens")
        .and_then(|v| v.as_u64())
    {
        result["cache_read_input_tokens"] = json!(cached);
    }
    if let Some(cached) = u
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(|v| v.as_u64())
    {
        if result.get("cache_read_input_tokens").is_none() {
            result["cache_read_input_tokens"] = json!(cached);
        }
    }

    let nested_cache_write = u
        .pointer("/input_tokens_details/cache_write_tokens")
        .and_then(|v| v.as_u64())
        .or_else(|| {
            u.pointer("/prompt_tokens_details/cache_write_tokens")
                .and_then(|v| v.as_u64())
        });
    if let Some(cache_write) = nested_cache_write {
        result["cache_creation_input_tokens"] = json!(cache_write);
    }

    if let Some(v) = u.get("cache_read_input_tokens") {
        result["cache_read_input_tokens"] = v.clone();
    }
    if let Some(v) = u.get("cache_creation_input_tokens") {
        result["cache_creation_input_tokens"] = v.clone();
    }

    // OpenAI/Responses input (prompt_tokens/input_tokens) is cache-inclusive; Anthropic
    // input_tokens is fresh. This mapping is claude-billed only (Codex passthrough uses
    // from_codex_response_*), so subtract cache_read + cache_creation to avoid counting
    // cached tokens both as input and in the cache buckets. Buckets are mutually exclusive:
    // input + cache_read + cache_creation == upstream input. Covers non-streaming and
    // streaming (streaming_responses).
    let cached = result
        .get("cache_read_input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_creation = result
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if cached > 0 || cache_creation > 0 {
        result["input_tokens"] = json!(input.saturating_sub(cached).saturating_sub(cache_creation));
    }

    result
}

fn convert_messages_to_input(messages: &[Value]) -> Result<Vec<Value>, ProxyError> {
    let mut input = Vec::new();

    for msg in messages {
        let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
        let content = msg.get("content");
        let message_input_start = input.len();

        match content {
            Some(Value::String(text)) => {
                let content_type = if role == "assistant" {
                    "output_text"
                } else {
                    "input_text"
                };
                input.push(json!({
                    "role": role,
                    "content": [{ "type": content_type, "text": text }]
                }));
            }
            Some(Value::Array(blocks)) => {
                let mut message_content = Vec::new();

                for block in blocks {
                    let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");

                    match block_type {
                        "text" => {
                            if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                                let content_type = if role == "assistant" {
                                    "output_text"
                                } else {
                                    "input_text"
                                };
                                message_content.push(json!({
                                    "type": content_type,
                                    "text": text
                                }));
                            }
                        }
                        "image" => {
                            if let Some(image) = anthropic_image_to_responses_part(block) {
                                message_content.push(image);
                            } else {
                                log::warn!(
                                    "[Responses] Unsupported or invalid Anthropic image block"
                                );
                            }
                        }
                        "document" => {
                            if let Some(file) = anthropic_document_to_responses_part(block) {
                                message_content.push(file);
                            } else {
                                log::warn!(
                                    "[Responses] Unsupported or invalid Anthropic document block"
                                );
                            }
                        }
                        "tool_use" => {
                            if !message_content.is_empty() {
                                input.push(json!({
                                    "role": role,
                                    "content": message_content.clone()
                                }));
                                message_content.clear();
                            }

                            let id = block.get("id").and_then(|i| i.as_str()).unwrap_or("");
                            let name = block.get("name").and_then(|n| n.as_str()).unwrap_or("");
                            let arguments = block.get("input").cloned().unwrap_or(json!({}));

                            input.push(json!({
                                "type": "function_call",
                                "call_id": id,
                                "name": name,
                                "arguments": canonical_json_string(&arguments)
                            }));
                        }
                        "tool_result" => {
                            if !message_content.is_empty() {
                                input.push(json!({
                                    "role": role,
                                    "content": message_content.clone()
                                }));
                                message_content.clear();
                            }

                            let call_id = block
                                .get("tool_use_id")
                                .and_then(|i| i.as_str())
                                .unwrap_or("");
                            let output = anthropic_tool_result_to_responses_output(block);

                            input.push(json!({
                                "type": "function_call_output",
                                "call_id": call_id,
                                "output": output
                            }));
                        }
                        "thinking" | "redacted_thinking" => {
                            if let Some(reasoning_item) =
                                openai_reasoning_item_from_anthropic_block(block)
                            {
                                if !message_content.is_empty() {
                                    input.push(json!({"role": role, "content": message_content}));
                                    message_content = Vec::new();
                                }
                                input.push(reasoning_item);
                            }
                        }
                        _ => {}
                    }
                }

                if !message_content.is_empty() {
                    input.push(json!({
                        "role": role,
                        "content": message_content
                    }));
                }
            }
            _ => {
                input.push(json!({ "role": role }));
            }
        }
        // A replayed reasoning item is only valid when the same assistant
        // generation also contains a following message/function call item.
        // Reasoning-only incomplete turns otherwise brick the next request with
        // "reasoning item ... without its required following item".
        if role == "assistant" {
            let mut has_generated_follower = false;
            for index in (message_input_start..input.len()).rev() {
                let item_type = input[index].get("type").and_then(Value::as_str);
                let is_assistant_message =
                    input[index].get("role").and_then(Value::as_str) == Some("assistant");
                if item_type == Some("reasoning") {
                    if !has_generated_follower {
                        input.remove(index);
                    }
                } else if matches!(item_type, Some("function_call" | "web_search_call"))
                    || is_assistant_message
                {
                    has_generated_follower = true;
                }
            }
        }
    }

    Ok(input)
}

pub fn responses_to_anthropic(body: Value) -> Result<Value, ProxyError> {
    let output = body
        .get("output")
        .and_then(|o| o.as_array())
        .ok_or_else(|| ProxyError::TransformError("No output in response".to_string()))?;

    let mut content = Vec::new();
    let mut has_tool_use = false;

    for item in output {
        let item_type = item.get("type").and_then(|t| t.as_str()).unwrap_or("");

        match item_type {
            "message" => {
                if let Some(msg_content) = item.get("content").and_then(|c| c.as_array()) {
                    for block in msg_content {
                        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if block_type == "output_text" {
                            if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                                if !text.is_empty() {
                                    content.push(json!({"type": "text", "text": text}));
                                }
                            }
                        } else if block_type == "refusal" {
                            if let Some(refusal) = block.get("refusal").and_then(|t| t.as_str()) {
                                if !refusal.is_empty() {
                                    content.push(json!({"type": "text", "text": refusal}));
                                }
                            }
                        }
                    }
                }
            }
            "function_call" => {
                let call_id = item.get("call_id").and_then(|i| i.as_str()).unwrap_or("");
                let name = item.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args_str = item
                    .get("arguments")
                    .and_then(|a| a.as_str())
                    .unwrap_or("{}");
                let input: Value = serde_json::from_str(args_str).unwrap_or(json!({}));
                let input = sanitize_anthropic_tool_use_input(name, input);

                content.push(json!({
                    "type": "tool_use",
                    "id": call_id,
                    "name": name,
                    "input": input
                }));
                has_tool_use = true;
            }
            "reasoning" => {
                if let Some(block) = anthropic_block_from_openai_reasoning_item(item) {
                    content.push(block);
                }
            }

            _ => {}
        }
    }

    Ok(json!({
        "id": body.get("id").and_then(|i| i.as_str()).unwrap_or(""),
        "type": "message",
        "role": "assistant",
        "content": content,
        "model": body.get("model").and_then(|m| m.as_str()).unwrap_or(""),
        "stop_reason": map_responses_stop_reason(
            body.get("status").and_then(|s| s.as_str()),
            has_tool_use,
            body.pointer("/incomplete_details/reason")
                .and_then(|r| r.as_str()),
        ),
        "stop_sequence": null,
        "usage": build_anthropic_usage_from_responses(body.get("usage"))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_to_responses_removes_billing_header_from_system_string() {
        let input = json!({
            "model": "gpt-5",
            "system": "x-anthropic-billing-header: cc_version=2.1.120.cf9; cc_entrypoint=cli; cch=543cf;\nYou are helpful.",
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert_eq!(result["instructions"], json!("You are helpful."));
    }

    #[test]
    fn anthropic_to_responses_removes_billing_header_from_system_array() {
        let input = json!({
            "model": "gpt-5",
            "system": [{
                "type": "text",
                "text": "x-anthropic-billing-header: cc_version=2.1.120.cf9; cc_entrypoint=cli; cch=543cf;\nProject instructions"
            }],
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert_eq!(result["instructions"], json!("Project instructions"));
    }

    #[test]
    fn anthropic_to_responses_omits_empty_billing_header_system_block() {
        let input = json!({
            "model": "gpt-5",
            "system": [{
                "type": "text",
                "text": "x-anthropic-billing-header: cc_version=2.1.120.cf9; cc_entrypoint=cli; cch=543cf;"
            }],
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert!(result.get("instructions").is_none());
    }

    #[test]
    fn anthropic_to_responses_keeps_non_leading_billing_header_text() {
        let input = json!({
            "model": "gpt-5",
            "system": "Keep this literal:\nx-anthropic-billing-header: example",
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert_eq!(
            result["instructions"],
            json!("Keep this literal:\nx-anthropic-billing-header: example")
        );
    }

    #[test]
    fn anthropic_to_responses_codex_oauth_sets_required_contract_fields() {
        let input = json!({
            "model": "gpt-5-codex",
            "max_tokens": 1024,
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result = anthropic_to_responses(input, None, true, true).expect("transform responses");

        assert_eq!(result["store"], json!(false));
        assert_eq!(result["service_tier"], json!("priority"));
        assert_eq!(result["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(result["instructions"], json!(""));
        assert_eq!(result["tools"], json!([]));
        assert_eq!(result["parallel_tool_calls"], json!(false));
        assert_eq!(result["stream"], json!(true));
    }

    #[test]
    fn anthropic_to_responses_codex_oauth_strips_unsupported_fields() {
        let input = json!({
            "model": "gpt-5-codex",
            "max_tokens": 1024,
            "temperature": 0.7,
            "top_p": 0.9,
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result = anthropic_to_responses(input, None, true, true).expect("transform responses");

        assert!(result.get("max_output_tokens").is_none());
        assert!(result.get("temperature").is_none());
        assert!(result.get("top_p").is_none());
    }

    #[test]
    fn anthropic_to_responses_non_codex_keeps_openai_fields() {
        let input = json!({
            "model": "gpt-5-codex",
            "max_tokens": 1024,
            "temperature": 0.7,
            "top_p": 0.9,
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert_eq!(result["max_output_tokens"], json!(1024));
        assert_eq!(result["temperature"], json!(0.7));
        assert_eq!(result["top_p"], json!(0.9));
        assert!(result.get("store").is_none());
        assert!(result.get("service_tier").is_none());
    }

    #[test]
    fn anthropic_to_responses_tool_result_preserves_blocks_and_error() {
        let input = json!({
            "model":"gpt-5",
            "messages":[{"role":"user","content":[{
                "type":"tool_result",
                "tool_use_id":"call_1",
                "is_error":true,
                "content":[
                    {"type":"text","text":"command failed"},
                    {"type":"image","source":{"type":"url","url":"https://example.com/error.png"}},
                    {"type":"document","title":"trace.pdf","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0="}}
                ]
            }]}]
        });

        let result = anthropic_to_responses(input, None, false, false).unwrap();
        let output = result["input"][0]["output"].as_array().unwrap();

        assert_eq!(output[0]["text"], TOOL_RESULT_ERROR_MARKER);
        assert_eq!(
            output[1],
            json!({"type":"input_text","text":"command failed"})
        );
        assert_eq!(output[2]["image_url"], "https://example.com/error.png");
        assert_eq!(output[3]["type"], "input_file");
        assert_eq!(output[3]["filename"], "trace.pdf");
    }

    #[test]
    fn anthropic_to_responses_url_image_and_document() {
        let input = json!({
            "model":"gpt-5",
            "messages":[{"role":"user","content":[
                {"type":"image","source":{"type":"url","url":"https://example.com/a.png"}},
                {"type":"document","title":"manual.pdf","source":{"type":"url","url":"https://example.com/manual.pdf"}}
            ]}]
        });

        let result = anthropic_to_responses(input, None, false, false).unwrap();
        let content = result["input"][0]["content"].as_array().unwrap();

        assert_eq!(content[0]["type"], "input_image");
        assert_eq!(content[0]["image_url"], "https://example.com/a.png");
        assert_eq!(content[1]["type"], "input_file");
        assert_eq!(content[1]["file_url"], "https://example.com/manual.pdf");
        assert_eq!(content[1]["filename"], "manual.pdf");
    }

    #[test]
    fn anthropic_to_responses_converts_mcp_tool_image() {
        let input = json!({
            "model":"gpt-5",
            "messages":[{"role":"user","content":[{
                "type":"tool_result",
                "tool_use_id":"call_1",
                "content":[{
                    "type":"image",
                    "mimeType":"image/webp",
                    "data":"MCP_RESPONSES_IMAGE_SENTINEL"
                }]
            }]}]
        });

        let result = anthropic_to_responses(input, None, false, false).unwrap();
        let output = result["input"][0]["output"].as_array().unwrap();

        assert_eq!(output[0]["type"], "input_text");
        assert!(!output[0]["text"]
            .as_str()
            .unwrap()
            .contains("MCP_RESPONSES_IMAGE_SENTINEL"));
        assert_eq!(output[1]["type"], "input_image");
        assert_eq!(
            output[1]["image_url"],
            "data:image/webp;base64,MCP_RESPONSES_IMAGE_SENTINEL"
        );
    }

    #[test]
    fn anthropic_to_responses_converts_json_string_tool_image() {
        let residual_base64 = "A".repeat(20_000);
        let encoded = json!({
            "content":[
                {
                    "type":"image_url",
                    "image_url":{"url":"data:image/png;base64,STRING_RESPONSES_SENTINEL"}
                },
                {"type":"video","data":residual_base64}
            ]
        })
        .to_string();
        let input = json!({
            "model":"gpt-5",
            "messages":[{"role":"user","content":[{
                "type":"tool_result",
                "tool_use_id":"call_1",
                "content":encoded
            }]}]
        });

        let result = anthropic_to_responses(input, None, false, false).unwrap();
        let output = result["input"][0]["output"].as_array().unwrap();
        let image = output
            .iter()
            .find(|part| part["type"] == "input_image")
            .expect("stringified image must stay a Responses image");

        assert_eq!(
            image["image_url"],
            "data:image/png;base64,STRING_RESPONSES_SENTINEL"
        );
        assert!(output
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .all(|text| !text.contains("STRING_RESPONSES_SENTINEL")));
        let serialized = result.to_string();
        assert!(serialized.contains("[cc-switch: omitted 20000 bytes]"));
        assert!(!serialized.contains(&"A".repeat(64)));
    }

    #[test]
    fn anthropic_to_responses_maps_reasoning_effort_for_gpt5_models() {
        let input = json!({
            "model": "gpt-5.4",
            "max_tokens": 1024,
            "thinking": {"type": "adaptive"},
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert_eq!(result["reasoning"]["effort"], json!("xhigh"));
    }

    #[test]
    fn anthropic_to_responses_preserves_max_for_supported_models() {
        for (model, expected) in [
            ("gpt-5.6", "max"),
            ("gpt-5.6-sol", "max"),
            ("GPT-6.1-Terra", "max"),
            ("gpt-5.5", "xhigh"),
            ("gpt-6.1-codex", "xhigh"),
            ("gpt-6.1-sol-2026-10-01", "xhigh"),
            ("gpt-5.6-", "max"),
            ("gpt-5.+6-sol", "max"),
            ("gpt-5.06-sol", "max"),
        ] {
            let input = json!({
                "model": model,
                "thinking": {"type": "adaptive"},
                "output_config": {"effort": "max"},
                "messages": [{"role": "user", "content": "Hello"}]
            });
            let result = anthropic_to_responses(input, None, false, false).unwrap();
            assert_eq!(result["reasoning"]["effort"], expected, "model {model}");
        }
    }

    #[test]
    fn anthropic_to_responses_codex_oauth_fast_mode_can_be_disabled() {
        let input = json!({
            "model": "gpt-5-codex",
            "max_tokens": 1024,
            "messages": [{"role": "user", "content": "Hello"}]
        });

        let result = anthropic_to_responses(input, None, true, false).expect("transform responses");

        assert_eq!(result["store"], json!(false));
        assert_eq!(result["include"], json!(["reasoning.encrypted_content"]));
        assert!(result.get("service_tier").is_none());
    }

    #[test]
    fn responses_to_anthropic_read_tool_drops_empty_pages() {
        let input = json!({
            "id": "resp_read",
            "status": "completed",
            "model": "gpt-5.4",
            "output": [{
                "type": "function_call",
                "call_id": "call_read",
                "name": "Read",
                "arguments": "{\"file_path\":\"/tmp/demo.py\",\"limit\":2000,\"offset\":0,\"pages\":\"\"}"
            }]
        });

        let result = responses_to_anthropic(input).expect("transform responses");

        assert_eq!(result["content"][0]["type"], "tool_use");
        assert_eq!(result["content"][0]["name"], "Read");
        assert!(result["content"][0]["input"].get("pages").is_none());
    }

    #[test]
    fn responses_to_anthropic_read_tool_preserves_whitespace_pages() {
        let input = json!({
            "id": "resp_read",
            "status": "completed",
            "model": "gpt-5.4",
            "output": [{
                "type": "function_call",
                "call_id": "call_read",
                "name": "Read",
                "arguments": "{\"file_path\":\"/tmp/demo.py\",\"pages\":\" \"}"
            }]
        });

        let result = responses_to_anthropic(input).expect("transform responses");

        assert_eq!(
            result["content"][0]["input"],
            json!({"file_path": "/tmp/demo.py", "pages": " "})
        );
    }

    #[test]
    fn responses_to_anthropic_read_tool_preserves_non_empty_pages() {
        let input = json!({
            "id": "resp_read",
            "status": "completed",
            "model": "gpt-5.4",
            "output": [{
                "type": "function_call",
                "call_id": "call_read",
                "name": "Read",
                "arguments": "{\"file_path\":\"/tmp/example.pdf\",\"pages\":\"1-3\"}"
            }]
        });

        let result = responses_to_anthropic(input).expect("transform responses");

        assert_eq!(
            result["content"][0]["input"],
            json!({"file_path": "/tmp/example.pdf", "pages": "1-3"})
        );
    }

    #[test]
    fn responses_to_anthropic_does_not_sanitize_non_read_tool_pages() {
        let input = json!({
            "id": "resp_1",
            "status": "completed",
            "model": "gpt-5.4",
            "output": [{
                "type": "function_call",
                "call_id": "call_other",
                "name": "OtherTool",
                "arguments": "{\"pages\":\"\"}"
            }]
        });

        let result = responses_to_anthropic(input).expect("transform responses");

        assert_eq!(result["content"][0]["input"], json!({"pages": ""}));
    }

    #[test]
    fn responses_usage_uses_openai_field_name_fallbacks() {
        let result = build_anthropic_usage_from_responses(Some(&json!({
            "prompt_tokens": 120,
            "completion_tokens": 45
        })));

        assert_eq!(result["input_tokens"], json!(120));
        assert_eq!(result["output_tokens"], json!(45));
    }

    #[test]
    fn responses_usage_prefers_anthropic_field_names() {
        let result = build_anthropic_usage_from_responses(Some(&json!({
            "input_tokens": 100,
            "prompt_tokens": 120,
            "output_tokens": 50,
            "completion_tokens": 45
        })));

        assert_eq!(result["input_tokens"], json!(100));
        assert_eq!(result["output_tokens"], json!(50));
    }

    #[test]
    fn responses_usage_subtracts_cache_from_input() {
        // input_tokens is cache-inclusive on the wire; Anthropic input_tokens must be
        // fresh input (this path is billed as claude, which does not subtract cache again).
        let result = build_anthropic_usage_from_responses(Some(&json!({
            "input_tokens": 100,
            "output_tokens": 50,
            "input_tokens_details": {"cached_tokens": 80}
        })));

        assert_eq!(result["input_tokens"], json!(20));
        assert_eq!(result["output_tokens"], json!(50));
        assert_eq!(result["cache_read_input_tokens"], json!(80));
    }

    #[test]
    fn responses_usage_maps_nested_cache_write_tokens() {
        let result = build_anthropic_usage_from_responses(Some(&json!({
            "input_tokens": 100,
            "output_tokens": 10,
            "input_tokens_details": {
                "cached_tokens": 30,
                "cache_write_tokens": 20
            }
        })));

        assert_eq!(result["input_tokens"], json!(50));
        assert_eq!(result["cache_read_input_tokens"], json!(30));
        assert_eq!(result["cache_creation_input_tokens"], json!(20));
    }

    #[test]
    fn anthropic_to_responses_defaults_missing_tool_schema_type() {
        let input = json!({
            "model": "gpt-4o",
            "max_tokens": 1024,
            "messages": [{"role": "user", "content": "Weather?"}],
            "tools": [{
                "name": "get_weather",
                "description": "Get weather info",
                "input_schema": {"properties": {"location": {"type": "string"}}}
            }]
        });

        let result = anthropic_to_responses(input, None, false, false).unwrap();
        let parameters = &result["tools"][0]["parameters"];

        assert_eq!(parameters["type"], json!("object"));
        assert_eq!(
            parameters["properties"]["location"]["type"],
            json!("string")
        );
    }

    #[test]
    fn anthropic_to_responses_defaults_empty_tool_schema() {
        let input = json!({
            "model": "gpt-4o",
            "max_tokens": 1024,
            "messages": [{"role": "user", "content": "Do work"}],
            "tools": [{"name": "do_work", "input_schema": {}}]
        });

        let result = anthropic_to_responses(input, None, false, false).unwrap();
        let parameters = &result["tools"][0]["parameters"];

        assert_eq!(parameters, &json!({"type": "object", "properties": {}}));
    }

    #[test]
    fn anthropic_to_responses_tool_arguments_are_canonical() {
        let input = json!({
            "model": "gpt-5.4",
            "messages": [{
                "role": "assistant",
                "content": [{
                    "type": "tool_use",
                    "id": "call_1",
                    "name": "tool",
                    "input": {"b": 2, "a": 1}
                }]
            }]
        });

        let result =
            anthropic_to_responses(input, None, false, false).expect("transform responses");

        assert_eq!(result["input"][0]["arguments"], "{\"a\":1,\"b\":2}");
    }
    #[test]
    fn test_encrypted_reasoning_round_trips_through_anthropic_history() {
        let original = json!({
            "type": "reasoning",
            "id": "rs_123",
            "summary": [{"type": "summary_text", "text": "Need a tool."}],
            "encrypted_content": "opaque-ciphertext"
        });
        let response = json!({
            "id": "resp_123",
            "status": "completed",
            "model": "gpt-5.6",
            "output": [original.clone()],
            "usage": {"input_tokens": 10, "output_tokens": 2}
        });

        let anthropic = responses_to_anthropic(response).unwrap();
        let thinking = anthropic["content"][0].clone();
        assert_eq!(thinking["type"], "thinking");
        assert!(thinking["signature"]
            .as_str()
            .is_some_and(|value| value.starts_with("ccswitch-openai-reasoning-v1:")));

        let replay = anthropic_to_responses(
            json!({
                "model": "gpt-5.6",
                "messages": [{"role": "assistant", "content": [
                    thinking,
                    {"type": "tool_use", "id": "call_1", "name": "lookup", "input": {}}
                ]}]
            }),
            None,
            true,
            false,
        )
        .unwrap();
        assert_eq!(replay["input"][0], original);
        assert_eq!(replay["input"][1]["type"], "function_call");
    }

    #[test]
    fn test_replayed_legacy_envelope_omits_output_only_fields() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

        // A pre-whitelist envelope keeps the backend output item verbatim,
        // including the `status` field the official Codex backend started
        // emitting on 2026-10-03 and rejects as an unknown input parameter.
        let legacy = json!({
            "id": "rs_legacy",
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "prior turn"}],
            "encrypted_content": "opaque",
            "status": "completed"
        });
        let signature = format!(
            "ccswitch-openai-reasoning-v1:{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&legacy).unwrap())
        );
        let replay = anthropic_to_responses(
            json!({
                "model": "gpt-5.6",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": [
                        {"type": "thinking", "thinking": "prior turn", "signature": signature},
                        {"type": "tool_use", "id": "call_9", "name": "lookup", "input": {}}
                    ]},
                    {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": "call_9", "content": "ok"}
                    ]}
                ]
            }),
            None,
            true,
            false,
        )
        .unwrap();
        let reasoning_items: Vec<&Value> = replay["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
            .collect();
        assert_eq!(reasoning_items.len(), 1);
        assert_eq!(
            reasoning_items[0],
            &json!({
                "id": "rs_legacy",
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "prior turn"}],
                "encrypted_content": "opaque"
            })
        );
    }

    #[test]
    fn test_reasoning_only_assistant_turn_is_not_replayed() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_orphan",
            "summary": [],
            "encrypted_content": "opaque"
        });
        let block = anthropic_block_from_openai_reasoning_item(&item).unwrap();
        let replay = anthropic_to_responses(
            json!({
                "model": "gpt-5.6",
                "messages": [
                    {"role": "assistant", "content": [block]},
                    {"role": "user", "content": "continue"}
                ]
            }),
            None,
            true,
            false,
        )
        .unwrap();

        assert_eq!(replay["input"].as_array().unwrap().len(), 1);
        assert_eq!(replay["input"][0]["role"], "user");
    }
}
