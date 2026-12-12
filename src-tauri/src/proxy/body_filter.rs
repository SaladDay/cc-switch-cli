use serde_json::Value;
use std::collections::HashSet;

#[cfg(test)]
pub fn filter_private_params(body: Value) -> Value {
    filter_private_params_with_whitelist(body, &[])
}

pub fn filter_private_params_with_whitelist(body: Value, whitelist: &[String]) -> Value {
    let whitelist_set: HashSet<&str> = whitelist.iter().map(|item| item.as_str()).collect();
    filter_recursive_with_whitelist(body, FilterScope::Normal, &mut Vec::new(), &whitelist_set)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterScope {
    Normal,
    SchemaNameMap,
    UserData,
}

fn filter_recursive_with_whitelist(
    value: Value,
    scope: FilterScope,
    removed_keys: &mut Vec<String>,
    whitelist: &HashSet<&str>,
) -> Value {
    if scope == FilterScope::UserData {
        return value;
    }
    match value {
        Value::Object(map) => {
            let is_tool_use = map
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.ends_with("tool_use"));
            let has_name = map.contains_key("name");
            let filtered = map
                .into_iter()
                .filter_map(|(key, value)| {
                    if key.starts_with('_')
                        && !whitelist.contains(key.as_str())
                        && scope != FilterScope::SchemaNameMap
                    {
                        removed_keys.push(key);
                        None
                    } else {
                        let child_scope = if matches_schema_name_map(&key) {
                            FilterScope::SchemaNameMap
                        } else if is_tool_argument_key(&key, is_tool_use, has_name) {
                            FilterScope::UserData
                        } else {
                            FilterScope::Normal
                        };
                        let filtered_value = filter_recursive_with_whitelist(
                            value,
                            child_scope,
                            removed_keys,
                            whitelist,
                        );
                        Some((key, filtered_value))
                    }
                })
                .collect();

            if !removed_keys.is_empty() {
                log::debug!("[BodyFilter] filtered private params: {removed_keys:?}");
                removed_keys.clear();
            }

            Value::Object(filtered)
        }
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|value| filter_recursive_with_whitelist(value, scope, removed_keys, whitelist))
                .collect(),
        ),
        other => other,
    }
}

fn is_tool_argument_key(key: &str, is_tool_use: bool, has_name: bool) -> bool {
    match key {
        "input" => is_tool_use,
        "args" | "arguments" => has_name,
        _ => false,
    }
}

fn matches_schema_name_map(key: &str) -> bool {
    matches!(
        key,
        "properties" | "patternProperties" | "definitions" | "$defs"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_private_params_recursively() {
        let input = json!({
            "model": "claude-3-5-sonnet",
            "_top_secret": true,
            "messages": [{
                "role": "user",
                "_message_secret": true,
                "content": [{
                    "type": "text",
                    "text": "hello",
                    "_content_secret": true
                }]
            }],
            "metadata": {
                "keep": "ok",
                "_trace_id": "drop"
            }
        });

        let output = filter_private_params(input);

        assert!(output.get("_top_secret").is_none());
        assert!(output.pointer("/messages/0/_message_secret").is_none());
        assert!(output
            .pointer("/messages/0/content/0/_content_secret")
            .is_none());
        assert!(output.pointer("/metadata/_trace_id").is_none());
        assert_eq!(
            output
                .pointer("/metadata/keep")
                .and_then(|value| value.as_str()),
            Some("ok")
        );
    }

    #[test]
    fn preserves_json_schema_private_looking_property_names() {
        let input = json!({
            "tools": [{
                "name": "lookup",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "_id": {
                            "type": "string",
                            "_private_note": "drop"
                        },
                        "_meta": {"type": "object"}
                    },
                    "$defs": {
                        "_ref": {
                            "type": "string",
                            "_private_note": "drop"
                        }
                    },
                    "_internal_schema_note": "drop"
                }
            }]
        });

        let output = filter_private_params(input);
        let schema = &output["tools"][0]["input_schema"];

        assert!(schema["properties"].get("_id").is_some());
        assert!(schema["properties"].get("_meta").is_some());
        assert!(schema["$defs"].get("_ref").is_some());
        assert!(schema["properties"]["_id"].get("_private_note").is_none());
        assert!(schema["$defs"]["_ref"].get("_private_note").is_none());
        assert!(schema.get("_internal_schema_note").is_none());
    }

    #[test]
    fn test_tool_call_arguments_keep_underscore_keys() {
        let input = json!({
            "messages": [
                {
                    "role": "assistant",
                    "content": [
                        {
                            "type": "tool_use",
                            "id": "t1",
                            "name": "mcp__db__find",
                            "input": {"_id": "abc", "__typename": "User", "limit": 10}
                        },
                        {
                            "type": "server_tool_use",
                            "id": "s1",
                            "name": "web_search",
                            "input": {"_query_id": "q1", "query": "x"}
                        },
                        {"type": "text", "text": "hi", "_internal_note": "remove"}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}
                    ]
                }
            ],
            "contents": [{"parts": [{"functionCall": {"name": "f", "args": {"_id": "g"}}}]}]
        });

        let output = filter_private_params(input);
        let tool = &output["messages"][0]["content"][0];
        assert_eq!(tool["input"]["_id"], "abc");
        assert_eq!(tool["input"]["__typename"], "User");
        assert_eq!(tool["input"]["limit"], 10);
        let server_tool = &output["messages"][0]["content"][1];
        assert_eq!(server_tool["input"]["_query_id"], "q1");
        assert_eq!(server_tool["input"]["query"], "x");
        assert!(output["messages"][0]["content"][2]
            .get("_internal_note")
            .is_none());
        assert_eq!(
            output["contents"][0]["parts"][0]["functionCall"]["args"]["_id"],
            "g"
        );
    }
}
