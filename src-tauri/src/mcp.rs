use serde_json::{json, Value};
use std::collections::HashMap;

use crate::app_config::{AppType, McpConfig, McpServer, MultiAppConfig};
use crate::error::AppError;

/// 基础校验：允许 stdio/http/sse；或省略 type（视为 stdio）。对应必填字段存在
fn validate_server_spec(spec: &Value) -> Result<(), AppError> {
    if !spec.is_object() {
        return Err(AppError::McpValidation(
            "MCP 服务器连接定义必须为 JSON 对象".into(),
        ));
    }
    if let Some(type_val) = spec.get("type") {
        if !type_val.is_string() {
            return Err(AppError::McpValidation(
                "MCP 服务器 type 必须是字符串".into(),
            ));
        }
    }
    let t_opt = spec.get("type").and_then(|x| x.as_str());
    // 支持三种：stdio/http/sse；若缺省 type 则按 stdio 处理（与社区常见 .mcp.json 一致）
    let is_stdio = t_opt.map(|t| t == "stdio").unwrap_or(true);
    let is_http = t_opt.map(|t| t == "http").unwrap_or(false);
    let is_sse = t_opt.map(|t| t == "sse").unwrap_or(false);

    if !(is_stdio || is_http || is_sse) {
        return Err(AppError::McpValidation(
            "MCP 服务器 type 必须是 'stdio'、'http' 或 'sse'（或省略表示 stdio）".into(),
        ));
    }

    if is_stdio {
        let cmd = spec.get("command").and_then(|x| x.as_str()).unwrap_or("");
        if cmd.trim().is_empty() {
            return Err(AppError::McpValidation(
                "stdio 类型的 MCP 服务器缺少 command 字段".into(),
            ));
        }
    }
    if is_http {
        let url = spec.get("url").and_then(|x| x.as_str()).unwrap_or("");
        if url.trim().is_empty() {
            return Err(AppError::McpValidation(
                "http 类型的 MCP 服务器缺少 url 字段".into(),
            ));
        }
    }
    if is_sse {
        let url = spec.get("url").and_then(|x| x.as_str()).unwrap_or("");
        if url.trim().is_empty() {
            return Err(AppError::McpValidation(
                "sse 类型的 MCP 服务器缺少 url 字段".into(),
            ));
        }
    }
    Ok(())
}

#[allow(dead_code)] // v3.7.0: 旧的验证逻辑，保留用于未来可能的迁移
fn validate_mcp_entry(entry: &Value) -> Result<(), AppError> {
    let obj = entry
        .as_object()
        .ok_or_else(|| AppError::McpValidation("MCP 服务器条目必须为 JSON 对象".into()))?;

    let server = obj
        .get("server")
        .ok_or_else(|| AppError::McpValidation("MCP 服务器条目缺少 server 字段".into()))?;
    validate_server_spec(server)?;

    for key in ["name", "description", "homepage", "docs"] {
        if let Some(val) = obj.get(key) {
            if !val.is_string() {
                return Err(AppError::McpValidation(format!(
                    "MCP 服务器 {key} 必须为字符串"
                )));
            }
        }
    }

    if let Some(tags) = obj.get("tags") {
        let arr = tags
            .as_array()
            .ok_or_else(|| AppError::McpValidation("MCP 服务器 tags 必须为字符串数组".into()))?;
        if !arr.iter().all(|item| item.is_string()) {
            return Err(AppError::McpValidation(
                "MCP 服务器 tags 必须为字符串数组".into(),
            ));
        }
    }

    if let Some(enabled) = obj.get("enabled") {
        if !enabled.is_boolean() {
            return Err(AppError::McpValidation(
                "MCP 服务器 enabled 必须为布尔值".into(),
            ));
        }
    }

    Ok(())
}

fn normalize_server_keys(map: &mut HashMap<String, Value>) -> usize {
    let mut change_count = 0usize;
    let mut renames: Vec<(String, String)> = Vec::new();

    for (key_ref, value) in map.iter_mut() {
        let key = key_ref.clone();
        let Some(obj) = value.as_object_mut() else {
            continue;
        };

        let id_value = obj.get("id").cloned();

        let target_id: String;

        match id_value {
            Some(id_val) => match id_val.as_str() {
                Some(id_str) => {
                    let trimmed = id_str.trim();
                    if trimmed.is_empty() {
                        obj.insert("id".into(), json!(key.clone()));
                        change_count += 1;
                        target_id = key.clone();
                    } else {
                        if trimmed != id_str {
                            obj.insert("id".into(), json!(trimmed));
                            change_count += 1;
                        }
                        target_id = trimmed.to_string();
                    }
                }
                None => {
                    obj.insert("id".into(), json!(key.clone()));
                    change_count += 1;
                    target_id = key.clone();
                }
            },
            None => {
                obj.insert("id".into(), json!(key.clone()));
                change_count += 1;
                target_id = key.clone();
            }
        }

        if target_id != key {
            renames.push((key, target_id));
        }
    }

    for (old_key, new_key) in renames {
        if old_key == new_key {
            continue;
        }
        if map.contains_key(&new_key) {
            log::warn!("MCP 条目 '{old_key}' 的内部 id '{new_key}' 与现有键冲突，回退为原键");
            if let Some(value) = map.get_mut(&old_key) {
                if let Some(obj) = value.as_object_mut() {
                    if obj
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(|s| s != old_key)
                        .unwrap_or(true)
                    {
                        obj.insert("id".into(), json!(old_key.clone()));
                        change_count += 1;
                    }
                }
            }
            continue;
        }
        if let Some(mut value) = map.remove(&old_key) {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("id".into(), json!(new_key.clone()));
            }
            log::info!("MCP 条目键名已自动修复: '{old_key}' -> '{new_key}'");
            map.insert(new_key, value);
            change_count += 1;
        }
    }

    change_count
}

pub fn normalize_servers_for(config: &mut MultiAppConfig, app: &AppType) -> usize {
    let servers = &mut config.mcp_for_mut(app).servers;
    normalize_server_keys(servers)
}

fn extract_server_spec(entry: &Value) -> Result<Value, AppError> {
    let obj = entry
        .as_object()
        .ok_or_else(|| AppError::McpValidation("MCP 服务器条目必须为 JSON 对象".into()))?;
    let server = obj
        .get("server")
        .ok_or_else(|| AppError::McpValidation("MCP 服务器条目缺少 server 字段".into()))?;

    if !server.is_object() {
        return Err(AppError::McpValidation(
            "MCP 服务器 server 字段必须为 JSON 对象".into(),
        ));
    }

    Ok(server.clone())
}

/// 返回已启用的 MCP 服务器（过滤 enabled==true）
fn collect_enabled_servers(cfg: &McpConfig) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    for (id, entry) in cfg.servers.iter() {
        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !enabled {
            continue;
        }
        match extract_server_spec(entry) {
            Ok(spec) => {
                out.insert(id.clone(), spec);
            }
            Err(err) => {
                log::warn!("跳过无效的 MCP 条目 '{id}': {err}");
            }
        }
    }
    out
}

#[allow(dead_code)] // v3.7.0: 旧的分应用 API，保留用于未来可能的迁移
pub fn get_servers_snapshot_for(
    config: &mut MultiAppConfig,
    app: &AppType,
) -> (HashMap<String, Value>, usize) {
    let normalized = normalize_servers_for(config, app);
    let mut snapshot = config.mcp_for(app).servers.clone();
    snapshot.retain(|id, value| {
        let Some(obj) = value.as_object_mut() else {
            log::warn!("跳过无效的 MCP 条目 '{id}': 必须为 JSON 对象");
            return false;
        };

        obj.entry(String::from("id")).or_insert(json!(id));

        match validate_mcp_entry(value) {
            Ok(()) => true,
            Err(err) => {
                log::error!("config.json 中存在无效的 MCP 条目 '{id}': {err}");
                false
            }
        }
    });
    (snapshot, normalized)
}

#[allow(dead_code)] // v3.7.0: 旧的分应用 API，保留用于未来可能的迁移
pub fn upsert_in_config_for(
    config: &mut MultiAppConfig,
    app: &AppType,
    id: &str,
    spec: Value,
) -> Result<bool, AppError> {
    if id.trim().is_empty() {
        return Err(AppError::InvalidInput("MCP 服务器 ID 不能为空".into()));
    }
    normalize_servers_for(config, app);
    validate_mcp_entry(&spec)?;

    let mut entry_obj = spec
        .as_object()
        .cloned()
        .ok_or_else(|| AppError::McpValidation("MCP 服务器条目必须为 JSON 对象".into()))?;
    if let Some(existing_id) = entry_obj.get("id") {
        let Some(existing_id_str) = existing_id.as_str() else {
            return Err(AppError::McpValidation("MCP 服务器 id 必须为字符串".into()));
        };
        if existing_id_str != id {
            return Err(AppError::McpValidation(format!(
                "MCP 服务器条目中的 id '{existing_id_str}' 与参数 id '{id}' 不一致"
            )));
        }
    } else {
        entry_obj.insert(String::from("id"), json!(id));
    }

    let value = Value::Object(entry_obj);

    let servers = &mut config.mcp_for_mut(app).servers;
    let before = servers.get(id).cloned();
    servers.insert(id.to_string(), value);

    Ok(before.is_none())
}

#[allow(dead_code)] // v3.7.0: 旧的分应用 API，保留用于未来可能的迁移
pub fn delete_in_config_for(
    config: &mut MultiAppConfig,
    app: &AppType,
    id: &str,
) -> Result<bool, AppError> {
    if id.trim().is_empty() {
        return Err(AppError::InvalidInput("MCP 服务器 ID 不能为空".into()));
    }
    normalize_servers_for(config, app);
    let existed = config.mcp_for_mut(app).servers.remove(id).is_some();
    Ok(existed)
}

#[allow(dead_code)] // v3.7.0: 旧的分应用 API，保留用于未来可能的迁移
/// 设置启用状态（不执行落盘或文件同步）
pub fn set_enabled_flag_for(
    config: &mut MultiAppConfig,
    app: &AppType,
    id: &str,
    enabled: bool,
) -> Result<bool, AppError> {
    if id.trim().is_empty() {
        return Err(AppError::InvalidInput("MCP 服务器 ID 不能为空".into()));
    }
    normalize_servers_for(config, app);
    if let Some(spec) = config.mcp_for_mut(app).servers.get_mut(id) {
        // 写入 enabled 字段
        let mut obj = spec
            .as_object()
            .cloned()
            .ok_or_else(|| AppError::McpValidation("MCP 服务器定义必须为 JSON 对象".into()))?;
        obj.insert("enabled".into(), json!(enabled));
        *spec = Value::Object(obj);
    } else {
        // 若不存在则直接返回 false
        return Ok(false);
    }

    Ok(true)
}

/// 将 config.json 中 enabled==true 的项投影写入 ~/.claude.json
pub fn sync_enabled_to_claude(config: &MultiAppConfig) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Claude) {
        return Ok(());
    }
    let enabled = collect_enabled_servers(&config.mcp.claude);
    crate::claude_mcp::set_mcp_servers_map(&enabled)
}

fn import_json_mcp_entries<'a, I>(
    config: &mut MultiAppConfig,
    app_type: AppType,
    entries: I,
) -> usize
where
    I: IntoIterator<Item = (&'a String, Value)>,
{
    use crate::app_config::{McpApps, McpServer};

    if config.mcp.servers.is_none() {
        config.mcp.servers = Some(HashMap::new());
    }
    let servers = config.mcp.servers.as_mut().unwrap();

    let mut changed = 0;
    let mut errors = Vec::new();
    let app_label = match app_type {
        AppType::Claude => "Claude",
        AppType::Gemini => "Gemini",
        AppType::OpenCode => "OpenCode",
        AppType::Codex => "Codex",
        AppType::Hermes => "Hermes",
        AppType::Agy => "Antigravity",
        _ => app_type.as_str(),
    };

    for (id, spec) in entries {
        if let Err(e) = validate_server_spec(&spec) {
            log::warn!("跳过无效 MCP 服务器 '{id}': {e}");
            errors.push(format!("{id}: {e}"));
            continue;
        }

        if let Some(existing) = servers.get_mut(id.as_str()) {
            if !existing.apps.is_enabled_for(&app_type) {
                existing.apps.set_enabled_for(&app_type, true);
                changed += 1;
                log::info!("MCP 服务器 '{id}' 已启用 {app_label} 应用");
            }
        } else {
            let mut apps = McpApps::default();
            apps.set_enabled_for(&app_type, true);
            servers.insert(
                id.clone(),
                McpServer {
                    id: id.clone(),
                    name: id.clone(),
                    server: spec,
                    apps,
                    description: None,
                    homepage: None,
                    docs: None,
                    tags: Vec::new(),
                },
            );
            changed += 1;
            log::info!("导入新 {app_label} MCP 服务器 '{id}'");
        }
    }

    if !errors.is_empty() {
        log::warn!("导入完成，但有 {} 项失败: {:?}", errors.len(), errors);
    }

    changed
}

/// 从当前 Claude profile 导入 mcpServers 到统一结构（v3.7.0+）
/// 已存在的服务器将启用 Claude 应用，不覆盖其他字段和应用状态
pub fn import_from_claude(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    let path = crate::config::get_claude_mcp_path();
    let Some(text) = crate::claude_mcp::read_mcp_json(&path)? else {
        return Ok(0);
    };

    let v: Value = serde_json::from_str(&text)
        .map_err(|e| AppError::McpValidation(format!("解析 {} 失败: {e}", path.display())))?;
    let Some(map) = v.get("mcpServers").and_then(|x| x.as_object()) else {
        return Ok(0);
    };

    Ok(import_json_mcp_entries(
        config,
        AppType::Claude,
        map.iter().map(|(id, spec)| (id, spec.clone())),
    ))
}

/// 从 ~/.codex/config.toml 导入 MCP 到统一结构（v3.7.0+）
///
/// 格式支持：
/// - 正确格式：[mcp_servers.*]（Codex 官方标准）
/// - 错误格式：[mcp.servers.*]（容错读取，用于迁移错误写入的配置）
///
/// 已存在的服务器将启用 Codex 应用，不覆盖其他字段和应用状态
pub fn import_from_codex(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    use crate::app_config::{McpApps, McpServer};

    let text = crate::codex_config::read_and_validate_codex_config_text()?;
    if text.trim().is_empty() {
        return Ok(0);
    }

    let root: toml::Table = toml::from_str(&text)
        .map_err(|e| AppError::McpValidation(format!("解析 ~/.codex/config.toml 失败: {e}")))?;

    // 确保新结构存在
    if config.mcp.servers.is_none() {
        config.mcp.servers = Some(HashMap::new());
    }
    let servers = config.mcp.servers.as_mut().unwrap();

    let mut changed_total = 0usize;

    // helper：处理一组 servers 表
    let mut import_servers_tbl = |servers_tbl: &toml::value::Table| {
        let mut changed = 0usize;
        for (id, entry_val) in servers_tbl.iter() {
            let Some(entry_tbl) = entry_val.as_table() else {
                continue;
            };

            let toml_to_json = |toml_val: &toml::Value| -> Option<serde_json::Value> {
                match toml_val {
                    toml::Value::String(s) => Some(json!(s)),
                    toml::Value::Integer(i) => Some(json!(i)),
                    toml::Value::Float(f) => Some(json!(f)),
                    toml::Value::Boolean(b) => Some(json!(b)),
                    toml::Value::Array(arr) => {
                        let json_arr: Vec<serde_json::Value> = arr
                            .iter()
                            .filter_map(|item| match item {
                                toml::Value::String(s) => Some(json!(s)),
                                toml::Value::Integer(i) => Some(json!(i)),
                                toml::Value::Float(f) => Some(json!(f)),
                                toml::Value::Boolean(b) => Some(json!(b)),
                                _ => None,
                            })
                            .collect();
                        if json_arr.is_empty() {
                            None
                        } else {
                            Some(serde_json::Value::Array(json_arr))
                        }
                    }
                    toml::Value::Table(tbl) => {
                        let mut json_obj = serde_json::Map::new();
                        for (k, v) in tbl.iter() {
                            if let Some(s) = v.as_str() {
                                json_obj.insert(k.clone(), json!(s));
                            }
                        }
                        if json_obj.is_empty() {
                            None
                        } else {
                            Some(serde_json::Value::Object(json_obj))
                        }
                    }
                    toml::Value::Datetime(_) => None,
                }
            };

            // Codex 的远程 MCP 可以只写 `url`，不显式提供 `type`。
            // 仅在 `type` 真正缺失时才推断为 HTTP，避免掩盖显式但非法的配置。
            let typ = if entry_tbl.contains_key("type") {
                entry_tbl.get("type").and_then(|v| v.as_str())
            } else {
                entry_tbl
                    .get("url")
                    .and_then(|v| v.as_str())
                    .filter(|url| !url.trim().is_empty())
                    .map(|_| "http")
                    .or(Some("stdio"))
            };

            // 构建 JSON 规范
            let mut spec = serde_json::Map::new();
            if let Some(typ) = typ {
                spec.insert("type".into(), json!(typ));
            } else if let Some(type_val) = entry_tbl.get("type").and_then(toml_to_json) {
                spec.insert("type".into(), type_val);
            }

            // 核心字段（需要手动处理的字段）
            let core_fields = match typ {
                Some("stdio") => vec!["type", "command", "args", "env", "cwd"],
                // DB 中的统一规范使用 headers，Codex TOML 使用 http_headers。
                // 两者都必须视为核心字段，避免鉴权值落入通用日志路径。
                Some("http") | Some("sse") => vec!["type", "url", "headers", "http_headers"],
                _ => vec!["type"],
            };

            // 1. 处理核心字段（强类型）
            match typ {
                Some("stdio") => {
                    if let Some(cmd) = entry_tbl.get("command").and_then(|v| v.as_str()) {
                        spec.insert("command".into(), json!(cmd));
                    }
                    if let Some(args) = entry_tbl.get("args").and_then(|v| v.as_array()) {
                        let arr = args
                            .iter()
                            .filter_map(|x| x.as_str())
                            .map(|s| json!(s))
                            .collect::<Vec<_>>();
                        if !arr.is_empty() {
                            spec.insert("args".into(), serde_json::Value::Array(arr));
                        }
                    }
                    if let Some(cwd) = entry_tbl.get("cwd").and_then(|v| v.as_str()) {
                        if !cwd.trim().is_empty() {
                            spec.insert("cwd".into(), json!(cwd));
                        }
                    }
                    if let Some(env_tbl) = entry_tbl.get("env").and_then(|v| v.as_table()) {
                        let mut env_json = serde_json::Map::new();
                        for (k, v) in env_tbl.iter() {
                            if let Some(sv) = v.as_str() {
                                env_json.insert(k.clone(), json!(sv));
                            }
                        }
                        if !env_json.is_empty() {
                            spec.insert("env".into(), serde_json::Value::Object(env_json));
                        }
                    }
                }
                Some("http") | Some("sse") => {
                    if let Some(url) = entry_tbl.get("url").and_then(|v| v.as_str()) {
                        spec.insert("url".into(), json!(url));
                    }
                    // Read from http_headers (correct Codex format) or headers (legacy) with priority to http_headers
                    let headers_tbl = entry_tbl
                        .get("http_headers")
                        .and_then(|v| v.as_table())
                        .or_else(|| entry_tbl.get("headers").and_then(|v| v.as_table()));

                    if let Some(headers_tbl) = headers_tbl {
                        let mut headers_json = serde_json::Map::new();
                        for (k, v) in headers_tbl.iter() {
                            if let Some(sv) = v.as_str() {
                                headers_json.insert(k.clone(), json!(sv));
                            }
                        }
                        if !headers_json.is_empty() {
                            spec.insert("headers".into(), serde_json::Value::Object(headers_json));
                        }
                    }
                }
                _ => {}
            }

            // 2. 处理扩展字段和其他未知字段（通用 TOML → JSON 转换）
            for (key, toml_val) in entry_tbl.iter() {
                // 跳过已处理的核心字段
                if core_fields.contains(&key.as_str()) {
                    continue;
                }

                // 通用 TOML 值到 JSON 值转换
                let json_val = toml_to_json(toml_val);

                if let Some(val) = json_val {
                    spec.insert(key.clone(), val);
                    log::debug!("导入扩展字段 '{key}'（值已省略）");
                } else {
                    log::debug!("跳过复杂字段 '{key}' (TOML → JSON)");
                }
            }

            let spec_v = serde_json::Value::Object(spec);

            // 校验：单项失败继续处理
            if let Err(e) = validate_server_spec(&spec_v) {
                log::warn!("跳过无效 Codex MCP 项 '{id}': {e}");
                continue;
            }

            if let Some(existing) = servers.get_mut(id) {
                // 已存在：仅启用 Codex 应用
                if !existing.apps.codex {
                    existing.apps.codex = true;
                    changed += 1;
                    log::info!("MCP 服务器 '{id}' 已启用 Codex 应用");
                }
            } else {
                // 新建服务器：默认仅启用 Codex
                servers.insert(
                    id.clone(),
                    McpServer {
                        id: id.clone(),
                        name: id.clone(),
                        server: spec_v,
                        apps: McpApps {
                            claude: false,
                            codex: true,
                            gemini: false,
                            opencode: false,
                            hermes: false,
                            agy: false,
                        },
                        description: None,
                        homepage: None,
                        docs: None,
                        tags: Vec::new(),
                    },
                );
                changed += 1;
                log::info!("导入新 MCP 服务器 '{id}'");
            }
        }
        changed
    };

    // 1) 处理 mcp.servers
    if let Some(mcp_val) = root.get("mcp") {
        if let Some(mcp_tbl) = mcp_val.as_table() {
            if let Some(servers_val) = mcp_tbl.get("servers") {
                if let Some(servers_tbl) = servers_val.as_table() {
                    changed_total += import_servers_tbl(servers_tbl);
                }
            }
        }
    }

    // 2) 处理 mcp_servers
    if let Some(servers_val) = root.get("mcp_servers") {
        if let Some(servers_tbl) = servers_val.as_table() {
            changed_total += import_servers_tbl(servers_tbl);
        }
    }

    Ok(changed_total)
}

/// 将 config.json 中 Codex 的 enabled==true 项以 TOML 形式写入 ~/.codex/config.toml
///
/// 格式策略：
/// - 唯一正确格式：[mcp_servers] 顶层表（Codex 官方标准）
/// - 自动清理错误格式：[mcp.servers]（如果存在）
/// - 读取现有 config.toml；若语法无效则报错，不尝试覆盖
/// - 仅更新 `mcp_servers` 表，保留其它键
/// - 仅写入启用项；无启用项时清理 mcp_servers 表
pub fn sync_enabled_to_codex(config: &MultiAppConfig) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Codex) {
        return Ok(());
    }
    use toml_edit::{Item, Table};

    // 1) 收集启用项（Codex 维度）
    let enabled = collect_enabled_servers(&config.mcp.codex);

    // 2) 读取现有 config.toml 文本；保持无效 TOML 的错误返回（不覆盖文件）
    let base_text = crate::codex_config::read_and_validate_codex_config_text()?;

    // 3) 使用 toml_edit 解析（允许空文件）
    let mut doc = if base_text.trim().is_empty() {
        toml_edit::DocumentMut::default()
    } else {
        base_text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| AppError::McpValidation(format!("解析 config.toml 失败: {e}")))?
    };

    // 4) 清理可能存在的错误格式 [mcp.servers]
    if let Some(mcp_item) = doc.get_mut("mcp") {
        if let Some(tbl) = mcp_item.as_table_like_mut() {
            if tbl.contains_key("servers") {
                log::warn!("检测到错误的 MCP 格式 [mcp.servers]，正在清理并迁移到 [mcp_servers]");
                tbl.remove("servers");
            }
        }
    }

    // 5) 构造目标 servers 表（稳定的键顺序）
    if enabled.is_empty() {
        // 无启用项：移除 mcp_servers 表
        doc.as_table_mut().remove("mcp_servers");
    } else {
        // 构建 servers 表
        let mut servers_tbl = Table::new();
        let mut ids: Vec<_> = enabled.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let spec = enabled.get(&id).expect("spec must exist");
            // 复用通用转换函数（已包含扩展字段支持）
            match json_server_to_toml_table(spec) {
                Ok(table) => {
                    servers_tbl[&id[..]] = Item::Table(table);
                }
                Err(err) => {
                    log::error!("跳过无效的 MCP 服务器 '{id}': {err}");
                }
            }
        }
        // 使用唯一正确的格式：[mcp_servers]
        doc["mcp_servers"] = Item::Table(servers_tbl);
    }

    // 6) 写回（仅改 TOML，不触碰 auth.json）；toml_edit 会尽量保留未改区域的注释/空白/顺序
    let new_text = doc.to_string();
    let path = crate::codex_config::get_codex_config_path();
    crate::config::write_text_file(&path, &new_text)?;
    Ok(())
}

/// 将 config.json 中 enabled==true 的项投影写入 ~/.gemini/settings.json
pub fn sync_enabled_to_gemini(config: &MultiAppConfig) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Gemini) {
        return Ok(());
    }
    let enabled = collect_enabled_servers(&config.mcp.gemini);
    crate::gemini_mcp::set_mcp_servers_map(&enabled)
}

/// 从 ~/.gemini/settings.json 导入 mcpServers 到统一结构（v3.7.0+）
/// 已存在的服务器将启用 Gemini 应用，不覆盖其他字段和应用状态
pub fn import_from_gemini(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    let map = crate::gemini_mcp::read_mcp_servers_map()?;
    if map.is_empty() {
        return Ok(0);
    }
    Ok(import_json_mcp_entries(
        config,
        AppType::Gemini,
        map.iter().map(|(id, spec)| (id, spec.clone())),
    ))
}

/// OpenCode MCP: CC Switch 统一格式 → OpenCode 格式
fn convert_to_opencode_mcp_spec(spec: &Value) -> Result<Value, AppError> {
    let obj = spec
        .as_object()
        .ok_or_else(|| AppError::McpValidation("MCP spec must be a JSON object".into()))?;

    let typ = obj.get("type").and_then(|v| v.as_str()).unwrap_or("stdio");
    let mut result = serde_json::Map::new();

    match typ {
        "stdio" => {
            result.insert("type".into(), json!("local"));

            let cmd = obj.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let mut command = vec![json!(cmd)];
            if let Some(args) = obj.get("args").and_then(|v| v.as_array()) {
                command.extend(args.iter().cloned());
            }
            result.insert("command".into(), Value::Array(command));

            if let Some(env) = obj.get("env") {
                if env.is_object() && !env.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                    result.insert("environment".into(), env.clone());
                }
            }
            result.insert("enabled".into(), json!(true));
        }
        "sse" | "http" => {
            result.insert("type".into(), json!("remote"));
            if let Some(url) = obj.get("url") {
                result.insert("url".into(), url.clone());
            }
            if let Some(headers) = obj.get("headers") {
                if headers.is_object() && !headers.as_object().map(|o| o.is_empty()).unwrap_or(true)
                {
                    result.insert("headers".into(), headers.clone());
                }
            }
            result.insert("enabled".into(), json!(true));
        }
        other => {
            return Err(AppError::McpValidation(format!(
                "Unknown MCP type: {other}"
            )));
        }
    }

    Ok(Value::Object(result))
}

/// OpenCode MCP: OpenCode 格式 → CC Switch 统一格式
fn convert_from_opencode_mcp_spec(spec: &Value) -> Result<Value, AppError> {
    let obj = spec
        .as_object()
        .ok_or_else(|| AppError::McpValidation("OpenCode MCP spec must be a JSON object".into()))?;

    let typ = obj.get("type").and_then(|v| v.as_str()).unwrap_or("local");
    let mut result = serde_json::Map::new();

    match typ {
        "local" => {
            result.insert("type".into(), json!("stdio"));
            if let Some(command) = obj.get("command").and_then(|v| v.as_array()) {
                if let Some(cmd) = command.first().and_then(|v| v.as_str()) {
                    result.insert("command".into(), json!(cmd));
                }
                if command.len() > 1 {
                    result.insert("args".into(), Value::Array(command[1..].to_vec()));
                }
            }
            if let Some(env) = obj.get("environment") {
                if env.is_object() && !env.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                    result.insert("env".into(), env.clone());
                }
            }
        }
        "remote" => {
            // OpenCode connects to remote servers over Streamable HTTP
            result.insert("type".into(), json!("http"));
            if let Some(url) = obj.get("url") {
                result.insert("url".into(), url.clone());
            }
            if let Some(headers) = obj.get("headers") {
                if headers.is_object() && !headers.as_object().map(|o| o.is_empty()).unwrap_or(true)
                {
                    result.insert("headers".into(), headers.clone());
                }
            }
        }
        other => {
            return Err(AppError::McpValidation(format!(
                "Unknown OpenCode MCP type: {other}"
            )));
        }
    }

    Ok(Value::Object(result))
}

/// 从 ~/.config/opencode/opencode.json 导入 MCP 到统一结构
pub fn import_from_opencode(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    let map = crate::opencode_config::get_mcp_servers()?;
    if map.is_empty() {
        return Ok(0);
    }

    let mut converted = Vec::with_capacity(map.len());
    let mut convert_errors = Vec::new();
    for (id, spec) in &map {
        match convert_from_opencode_mcp_spec(spec) {
            Ok(unified) => converted.push((id, unified)),
            Err(err) => {
                log::warn!("跳过无效 OpenCode MCP 服务器 '{id}': {err}");
                convert_errors.push(format!("{id}: {err}"));
            }
        }
    }

    let changed = import_json_mcp_entries(config, AppType::OpenCode, converted);
    if !convert_errors.is_empty() {
        log::warn!(
            "OpenCode MCP 转换存在 {} 项失败: {:?}",
            convert_errors.len(),
            convert_errors
        );
    }
    Ok(changed)
}

// ============================================================================
// v3.7.0 新增：单个服务器同步和删除函数
// ============================================================================

/// 将单个 MCP 服务器同步到 Claude live 配置
pub fn sync_single_server_to_claude(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Claude) {
        return Ok(());
    }
    // 读取现有的 MCP 配置
    let current = crate::claude_mcp::read_mcp_servers_map()?;

    // 创建新的 HashMap，包含现有的所有服务器 + 当前要同步的服务器
    let mut updated = current;
    updated.insert(id.to_string(), server_spec.clone());

    // 写回
    crate::claude_mcp::set_mcp_servers_map(&updated)
}

/// 从 Claude live 配置中移除单个 MCP 服务器
pub fn remove_server_from_claude(id: &str) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Claude) {
        return Ok(());
    }
    // 读取现有的 MCP 配置
    let mut current = crate::claude_mcp::read_mcp_servers_map()?;

    // 移除指定服务器
    current.remove(id);

    // 写回
    crate::claude_mcp::set_mcp_servers_map(&current)
}

/// 通用 JSON 值到 TOML 值转换器（支持简单类型和浅层嵌套）
///
/// 支持的类型转换：
/// - String → TOML String
/// - Number (i64) → TOML Integer
/// - Number (f64) → TOML Float
/// - Boolean → TOML Boolean
/// - Array[简单类型] → TOML Array
/// - Object → TOML Inline Table (仅字符串值)
///
/// 不支持的类型（返回 None）：
/// - null
/// - 深度嵌套对象
/// - 混合类型数组
fn json_value_to_toml_item(value: &Value, field_name: &str) -> Option<toml_edit::Item> {
    use toml_edit::{Array, InlineTable, Item};

    match value {
        Value::String(s) => Some(toml_edit::value(s.as_str())),

        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(toml_edit::value(i))
            } else if let Some(f) = n.as_f64() {
                Some(toml_edit::value(f))
            } else {
                log::warn!("跳过字段 '{field_name}': 无法转换的数字类型 {n}");
                None
            }
        }

        Value::Bool(b) => Some(toml_edit::value(*b)),

        Value::Array(arr) => {
            // 只支持简单类型的数组（字符串、数字、布尔）
            let mut toml_arr = Array::default();
            let mut all_same_type = true;

            for item in arr {
                match item {
                    Value::String(s) => toml_arr.push(s.as_str()),
                    Value::Number(n) if n.is_i64() => toml_arr.push(n.as_i64().unwrap()),
                    Value::Number(n) if n.is_f64() => toml_arr.push(n.as_f64().unwrap()),
                    Value::Bool(b) => toml_arr.push(*b),
                    _ => {
                        all_same_type = false;
                        break;
                    }
                }
            }

            if all_same_type && !toml_arr.is_empty() {
                Some(Item::Value(toml_edit::Value::Array(toml_arr)))
            } else {
                log::warn!("跳过字段 '{field_name}': 不支持的数组类型（混合类型或嵌套结构）");
                None
            }
        }

        Value::Object(obj) => {
            // 只支持浅层对象（所有值都是字符串）→ TOML Inline Table
            let mut inline_table = InlineTable::new();
            let mut all_strings = true;

            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    // InlineTable 需要 Value 类型，toml_edit::value() 返回 Item，需要提取内部的 Value
                    inline_table.insert(k, s.into());
                } else {
                    all_strings = false;
                    break;
                }
            }

            if all_strings && !inline_table.is_empty() {
                Some(Item::Value(toml_edit::Value::InlineTable(inline_table)))
            } else {
                log::warn!("跳过字段 '{field_name}': 对象值包含非字符串类型，建议使用子表语法");
                None
            }
        }

        Value::Null => {
            log::debug!("跳过字段 '{field_name}': TOML 不支持 null 值");
            None
        }
    }
}

/// Helper: 将 JSON MCP 服务器规范转换为 toml_edit::Table
///
/// 策略：
/// 1. 核心字段（command, args, url, headers, env, cwd）使用强类型处理；
///    `type` 只用于选择核心字段，不写入 Codex TOML（Codex 不支持该字段）
/// 2. 扩展字段（timeout、retry 等）通过白名单列表自动转换
/// 3. 其他未知字段使用通用转换器尝试转换
fn json_server_to_toml_table(spec: &Value) -> Result<toml_edit::Table, AppError> {
    use toml_edit::{Array, Item, Table};

    let mut t = Table::new();
    let typ = spec.get("type").and_then(|v| v.as_str()).unwrap_or("stdio");
    // Codex 的 `[mcp_servers.<id>]` 不认识 `type` 字段：普通模式下会告警
    // "is ignored"，`--strict-config` 下直接校验失败。传输方式由 Codex 根据
    // `command`（stdio）或 `url`（streamable HTTP）自行推断，导入侧
    // （`import_from_codex`）在缺少 `type` 时也按同样规则推断，因此这里不写出
    // `type`，只用它来决定写哪些核心字段。

    // 定义核心字段（已在下方处理，跳过通用转换）
    let core_fields = match typ {
        "stdio" => vec!["type", "command", "args", "env", "cwd"],
        "http" | "sse" => vec!["type", "url", "headers", "http_headers"],
        _ => vec!["type"],
    };

    // 定义扩展字段白名单（Codex 常见可选字段）
    let extended_fields = [
        // 通用字段
        "timeout",
        "timeout_ms",
        "startup_timeout_ms",
        "startup_timeout_sec",
        "connection_timeout",
        "read_timeout",
        "debug",
        "log_level",
        "disabled",
        // stdio 特有
        "shell",
        "encoding",
        "working_dir",
        "restart_on_exit",
        "max_restart_count",
        // http/sse 特有
        "retry_count",
        "max_retry_attempts",
        "retry_delay",
        "cache_tools_list",
        "verify_ssl",
        "insecure",
        "proxy",
    ];

    // 1. 处理核心字段（强类型）
    match typ {
        "stdio" => {
            let cmd = spec.get("command").and_then(|v| v.as_str()).unwrap_or("");
            t["command"] = toml_edit::value(cmd);

            if let Some(args) = spec.get("args").and_then(|v| v.as_array()) {
                let mut arr_v = Array::default();
                for a in args.iter().filter_map(|x| x.as_str()) {
                    arr_v.push(a);
                }
                if !arr_v.is_empty() {
                    t["args"] = Item::Value(toml_edit::Value::Array(arr_v));
                }
            }

            if let Some(cwd) = spec.get("cwd").and_then(|v| v.as_str()) {
                if !cwd.trim().is_empty() {
                    t["cwd"] = toml_edit::value(cwd);
                }
            }

            if let Some(env) = spec.get("env").and_then(|v| v.as_object()) {
                let mut env_tbl = Table::new();
                for (k, v) in env.iter() {
                    if let Some(s) = v.as_str() {
                        env_tbl[&k[..]] = toml_edit::value(s);
                    }
                }
                if !env_tbl.is_empty() {
                    t["env"] = Item::Table(env_tbl);
                }
            }
        }
        "http" | "sse" => {
            let url = spec.get("url").and_then(|v| v.as_str()).unwrap_or("");
            t["url"] = toml_edit::value(url);

            if let Some(headers) = spec.get("headers").and_then(|v| v.as_object()) {
                let mut h_tbl = Table::new();
                for (k, v) in headers.iter() {
                    if let Some(s) = v.as_str() {
                        h_tbl[&k[..]] = toml_edit::value(s);
                    }
                }
                if !h_tbl.is_empty() {
                    t["http_headers"] = Item::Table(h_tbl);
                }
            }
        }
        _ => {}
    }

    // 2. 处理扩展字段和其他未知字段
    if let Some(obj) = spec.as_object() {
        for (key, value) in obj {
            // 跳过已处理的核心字段
            if core_fields.contains(&key.as_str()) {
                continue;
            }

            // 尝试使用通用转换器
            if let Some(toml_item) = json_value_to_toml_item(value, key) {
                t[&key[..]] = toml_item;

                // 未知扩展字段同样可能携带 token / secret，只记录字段名。
                if extended_fields.contains(&key.as_str()) {
                    log::debug!("已转换扩展字段 '{key}'（值已省略）");
                } else {
                    log::debug!("已转换自定义字段 '{key}'（值已省略）");
                }
            }
        }
    }

    Ok(t)
}

/// 把单个 MCP server 表写入 `[mcp_servers]`，并保证该键是表。
///
/// `config.toml` 允许用户手工编辑。若 `mcp_servers` 是 inline table，
/// `as_table_mut` 会误判为不可用；若它是标量，直接通过 IndexMut 写入会 panic。
/// 与上游保持一致，在一个 doc 级辅助函数中统一处理这两种情况。
fn upsert_mcp_server_table(
    doc: &mut toml_edit::DocumentMut,
    id: &str,
    table: toml_edit::Table,
) -> Result<(), AppError> {
    if doc
        .get_mut("mcp_servers")
        .and_then(toml_edit::Item::as_table_like_mut)
        .is_none()
    {
        if doc.get("mcp_servers").is_some_and(|item| !item.is_none()) {
            log::warn!("config.toml 的 mcp_servers 不是表，已重置为空表");
        }
        doc["mcp_servers"] = toml_edit::table();
    }

    let servers = doc
        .get_mut("mcp_servers")
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| AppError::McpValidation("config.toml 的 mcp_servers 不是表".to_string()))?;
    servers.insert(id, toml_edit::Item::Table(table));
    Ok(())
}

/// 从 `[mcp_servers]` 和历史错误格式 `[mcp.servers]` 中删除单个服务器。
///
/// 使用 `as_table_like_mut` 同时支持普通表与合法的 inline table，避免界面
/// 报告删除成功但 live 配置仍保留该服务器。
fn remove_mcp_server_from_doc(doc: &mut toml_edit::DocumentMut, id: &str) {
    if let Some(item) = doc.get_mut("mcp_servers") {
        let user_authored = !item.is_none();
        match item.as_table_like_mut() {
            Some(mcp_servers) => {
                mcp_servers.remove(id);
            }
            None if user_authored => {
                log::warn!("config.toml 的 mcp_servers 不是表，无法删除服务器 '{id}'");
            }
            None => {}
        }
    }

    if let Some(mcp_table) = doc.get_mut("mcp").and_then(|item| item.as_table_like_mut()) {
        if let Some(servers) = mcp_table
            .get_mut("servers")
            .and_then(|item| item.as_table_like_mut())
        {
            if servers.remove(id).is_some() {
                log::warn!("从错误的 MCP 格式 [mcp.servers] 中清理了服务器 '{id}'");
            }
        }
    }
}

/// 将单个 MCP 服务器同步到 Codex live 配置
/// 始终使用 Codex 官方格式 [mcp_servers]，并清理可能存在的错误格式 [mcp.servers]
pub fn sync_single_server_to_codex(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Codex) {
        return Ok(());
    }
    // 读取现有的 config.toml
    let config_path = crate::codex_config::get_codex_config_path();

    let mut doc = if config_path.exists() {
        let content =
            std::fs::read_to_string(&config_path).map_err(|e| AppError::io(&config_path, e))?;
        // 解析失败必须报错而不是用空文档顶替：写回空文档会把用户
        // config.toml 里的其它段落（model/model_providers/注释等）整体清空。
        content
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| AppError::McpValidation(format!("解析 config.toml 失败: {e}")))?
    } else {
        toml_edit::DocumentMut::new()
    };

    // 清理可能存在的错误格式 [mcp.servers]
    if let Some(mcp_item) = doc.get_mut("mcp") {
        if let Some(tbl) = mcp_item.as_table_like_mut() {
            if tbl.contains_key("servers") {
                log::warn!("检测到错误的 MCP 格式 [mcp.servers]，正在清理并迁移到 [mcp_servers]");
                tbl.remove("servers");
            }
        }
    }

    // 将 JSON 服务器规范转换为 TOML 表
    let toml_table = json_server_to_toml_table(server_spec)?;
    upsert_mcp_server_table(&mut doc, id, toml_table)?;

    // 写回文件
    let new_text = doc.to_string();
    crate::config::write_text_file(&config_path, &new_text)?;

    Ok(())
}

/// 从 Codex live 配置中移除单个 MCP 服务器
/// 从正确的 [mcp_servers] 表中删除，同时清理可能存在于错误位置 [mcp.servers] 的数据
pub fn remove_server_from_codex(id: &str) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Codex) {
        return Ok(());
    }
    let config_path = crate::codex_config::get_codex_config_path();

    if !config_path.exists() {
        return Ok(()); // 文件不存在，无需删除
    }

    let content =
        std::fs::read_to_string(&config_path).map_err(|e| AppError::io(&config_path, e))?;

    // 尝试解析现有配置，如果失败则直接返回（无法删除不存在的内容）
    let mut doc = match content.parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(e) => {
            log::warn!("解析 Codex config.toml 失败: {e}，跳过删除操作");
            return Ok(());
        }
    };

    remove_mcp_server_from_doc(&mut doc, id);

    // 写回文件
    let new_text = doc.to_string();
    crate::config::write_text_file(&config_path, &new_text)?;

    Ok(())
}

/// 将单个 MCP 服务器同步到 Gemini live 配置
pub fn sync_single_server_to_gemini(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Gemini) {
        return Ok(());
    }

    // 读取现有的 MCP 配置
    let current = crate::gemini_mcp::read_mcp_servers_map()?;

    // 创建新的 HashMap，包含现有的所有服务器 + 当前要同步的服务器
    let mut updated = current;
    updated.insert(id.to_string(), server_spec.clone());

    // 写回
    crate::gemini_mcp::set_mcp_servers_map(&updated)
}

/// 从 Gemini live 配置中移除单个 MCP 服务器
pub fn remove_server_from_gemini(id: &str) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Gemini) {
        return Ok(());
    }

    // 读取现有的 MCP 配置
    let mut current = crate::gemini_mcp::read_mcp_servers_map()?;

    // 移除指定服务器
    current.remove(id);

    // 写回
    crate::gemini_mcp::set_mcp_servers_map(&current)
}

/// 将单个 MCP 服务器同步到 OpenCode live 配置
pub fn sync_single_server_to_opencode(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::OpenCode) {
        return Ok(());
    }

    let spec = convert_to_opencode_mcp_spec(server_spec)?;
    crate::opencode_config::set_mcp_server(id, spec)
}

/// 从 OpenCode live 配置中移除单个 MCP 服务器
pub fn remove_server_from_opencode(id: &str) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::OpenCode) {
        return Ok(());
    }

    crate::opencode_config::remove_mcp_server(id)
}

// ============================================================================
// Hermes MCP sync / remove / import
// ============================================================================
//
// Behavioural notes (aligned with upstream `mcp/hermes.rs`):
// - Hermes has NO explicit `type` field; it infers `stdio` from `command`
//   and `http` from `url`.
// - Hermes carries extra per-server fields: `enabled` / `timeout` /
//   `connect_timeout` / `tools` / `sampling` / `roots` / `auth`. These are
//   preserved on merge-on-write and stripped on import.

/// Hermes-private fields preserved on write and stripped on import.
const HERMES_EXTRA_FIELDS: &[&str] = &[
    "enabled",
    "timeout",
    "connect_timeout",
    "tools",
    "sampling",
    "roots",
    "auth",
];

fn should_sync_hermes_mcp() -> bool {
    crate::hermes_config::get_hermes_dir().exists()
}

/// Convert CC Switch's unified MCP format to the Hermes YAML shape.
fn convert_to_hermes_mcp_spec(spec: &Value) -> Result<Value, AppError> {
    let obj = spec
        .as_object()
        .ok_or_else(|| AppError::McpValidation("MCP spec must be a JSON object".into()))?;

    let typ = obj.get("type").and_then(|v| v.as_str()).unwrap_or("stdio");
    let mut result = serde_json::Map::new();

    match typ {
        "stdio" => {
            if let Some(command) = obj.get("command") {
                result.insert("command".into(), command.clone());
            }
            if let Some(args) = obj.get("args") {
                if args.is_array() && !args.as_array().map(|a| a.is_empty()).unwrap_or(true) {
                    result.insert("args".into(), args.clone());
                }
            }
            if let Some(env) = obj.get("env") {
                if env.is_object() && !env.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                    result.insert("env".into(), env.clone());
                }
            }
        }
        "sse" | "http" => {
            if let Some(url) = obj.get("url") {
                result.insert("url".into(), url.clone());
            }
            if let Some(headers) = obj.get("headers") {
                if headers.is_object() && !headers.as_object().map(|o| o.is_empty()).unwrap_or(true)
                {
                    result.insert("headers".into(), headers.clone());
                }
            }
        }
        other => {
            return Err(AppError::McpValidation(format!(
                "Unknown MCP type: {other}"
            )));
        }
    }

    // Hermes expects an explicit `enabled` flag; default to true on write.
    result.insert("enabled".into(), json!(true));

    Ok(Value::Object(result))
}

/// Convert Hermes YAML shape back to CC Switch's unified format, stripping
/// Hermes-private fields on the import path.
fn convert_from_hermes_mcp_spec(id: &str, spec: &Value) -> Result<Value, AppError> {
    let obj = spec
        .as_object()
        .ok_or_else(|| AppError::McpValidation("Hermes MCP spec must be a JSON object".into()))?;

    let mut result = serde_json::Map::new();

    if obj.contains_key("command") {
        result.insert("type".into(), json!("stdio"));

        if let Some(command) = obj.get("command") {
            result.insert("command".into(), command.clone());
        }
        if let Some(args) = obj.get("args") {
            if args.is_array() && !args.as_array().map(|a| a.is_empty()).unwrap_or(true) {
                result.insert("args".into(), args.clone());
            }
        }
        if let Some(env) = obj.get("env") {
            if env.is_object() && !env.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                result.insert("env".into(), env.clone());
            }
        }
    } else if obj.contains_key("url") {
        // Hermes speaks Streamable HTTP to a url unless the entry pins `transport: sse`
        let typ = if obj.get("transport").and_then(|v| v.as_str()) == Some("sse") {
            "sse"
        } else {
            "http"
        };
        result.insert("type".into(), json!(typ));

        if let Some(url) = obj.get("url") {
            result.insert("url".into(), url.clone());
        }
        if let Some(headers) = obj.get("headers") {
            if headers.is_object() && !headers.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                result.insert("headers".into(), headers.clone());
            }
        }
    } else {
        return Err(AppError::McpValidation(format!(
            "Hermes MCP server '{id}' has neither a 'command' nor 'url' field"
        )));
    }

    Ok(Value::Object(result))
}

fn spec_transport_type(spec: &Value) -> &str {
    spec.get("type").and_then(|v| v.as_str()).unwrap_or("stdio")
}

/// Merge `hermes_spec`, converted from `server_spec`, into the existing Hermes entry.
///
/// `transport: sse` makes Hermes use SSE without falling back to Streamable HTTP, so it is kept
/// while the server stays SSE but never added: rows stored as `sse` by earlier importers came
/// from plain `url` entries that Hermes reaches over Streamable HTTP.
fn merge_into_existing_entry(existing: &Value, hermes_spec: &Value, server_spec: &Value) -> Value {
    let mut merged = merge_hermes_spec(existing, hermes_spec);
    if spec_transport_type(server_spec) == "sse"
        && existing.get("transport").and_then(|v| v.as_str()) == Some("sse")
    {
        if let Some(obj) = merged.as_object_mut() {
            obj.insert("transport".into(), json!("sse"));
        }
    }
    merged
}

/// Merge: core fields come from `new_spec`, Hermes-specific fields are
/// preserved from `existing`.
fn merge_hermes_spec(existing: &Value, new_spec: &Value) -> Value {
    let mut result = serde_json::Map::new();

    if let Some(existing_obj) = existing.as_object() {
        for &field in HERMES_EXTRA_FIELDS {
            if let Some(val) = existing_obj.get(field) {
                result.insert(field.to_string(), val.clone());
            }
        }
    }

    if let Some(new_obj) = new_spec.as_object() {
        for (key, val) in new_obj {
            if HERMES_EXTRA_FIELDS.contains(&key.as_str()) && result.contains_key(key) {
                continue; // Existing Hermes-private fields win.
            }
            result.insert(key.clone(), val.clone());
        }
    }

    Value::Object(result)
}

/// Sync a single MCP server to the Hermes live config using
/// merge-on-write semantics (preserves Hermes-private fields).
pub fn sync_single_server_to_hermes(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Hermes) {
        return Ok(());
    }
    if !should_sync_hermes_mcp() {
        return Ok(());
    }

    let hermes_spec = convert_to_hermes_mcp_spec(server_spec)?;
    let id_owned = id.to_string();

    crate::hermes_config::update_mcp_servers_yaml(|servers| {
        let id_yaml = serde_yaml::Value::String(id_owned.clone());

        let merged_json = if let Some(existing_yaml) = servers.get(&id_yaml) {
            let existing_json = crate::hermes_config::yaml_to_json(existing_yaml)?;
            merge_into_existing_entry(&existing_json, &hermes_spec, server_spec)
        } else {
            hermes_spec.clone()
        };

        let merged_yaml_value = crate::hermes_config::json_to_yaml(&merged_json)?;
        servers.insert(id_yaml, merged_yaml_value);
        Ok(())
    })
}

/// Remove a single MCP server from the Hermes live config.
pub fn remove_server_from_hermes(id: &str) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Hermes) {
        return Ok(());
    }
    if !should_sync_hermes_mcp() {
        return Ok(());
    }

    let id_owned = id.to_string();
    crate::hermes_config::update_mcp_servers_yaml(|servers| {
        servers.remove(serde_yaml::Value::String(id_owned.clone()));
        Ok(())
    })
}

pub fn sync_servers_to_claude(servers: &HashMap<String, McpServer>) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Claude) {
        return Ok(());
    }
    let current = crate::claude_mcp::read_mcp_servers_map()?;
    let mut updated = current.clone();
    for server in servers.values() {
        if server.apps.is_enabled_for(&AppType::Claude) {
            updated.insert(server.id.clone(), server.server.clone());
        } else {
            updated.remove(&server.id);
        }
    }
    if updated == current {
        return Ok(());
    }
    crate::claude_mcp::set_mcp_servers_map(&updated)
}

pub fn sync_servers_to_gemini(servers: &HashMap<String, McpServer>) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Gemini) {
        return Ok(());
    }
    let current = crate::gemini_mcp::read_mcp_servers_map()?;
    let mut updated = current.clone();
    for server in servers.values() {
        if server.apps.is_enabled_for(&AppType::Gemini) {
            updated.insert(server.id.clone(), server.server.clone());
        } else {
            updated.remove(&server.id);
        }
    }
    if updated == current {
        return Ok(());
    }
    crate::gemini_mcp::set_mcp_servers_map(&updated)
}

pub fn sync_servers_to_codex(servers: &HashMap<String, McpServer>) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Codex) {
        return Ok(());
    }
    let config_path = crate::codex_config::get_codex_config_path();
    let has_enabled = servers
        .values()
        .any(|server| server.apps.is_enabled_for(&AppType::Codex));
    let original_content = if config_path.exists() {
        Some(std::fs::read_to_string(&config_path).map_err(|e| AppError::io(&config_path, e))?)
    } else {
        if !has_enabled {
            return Ok(());
        }
        None
    };

    let mut doc = match original_content.as_deref() {
        Some(content) => match content.parse::<toml_edit::DocumentMut>() {
            Ok(doc) => doc,
            Err(e) => {
                if has_enabled {
                    return Err(AppError::McpValidation(format!(
                        "解析 config.toml 失败: {e}"
                    )));
                }
                log::warn!("解析 Codex config.toml 失败: {e}，跳过删除操作");
                return Ok(());
            }
        },
        None => toml_edit::DocumentMut::new(),
    };

    if has_enabled {
        if let Some(mcp_item) = doc.get_mut("mcp") {
            if let Some(tbl) = mcp_item.as_table_like_mut() {
                if tbl.contains_key("servers") {
                    log::warn!(
                        "检测到错误的 MCP 格式 [mcp.servers]，正在清理并迁移到 [mcp_servers]"
                    );
                    tbl.remove("servers");
                }
            }
        }
    }

    for server in servers.values() {
        if server.apps.is_enabled_for(&AppType::Codex) {
            let toml_table = json_server_to_toml_table(&server.server)?;
            upsert_mcp_server_table(&mut doc, &server.id, toml_table)?;
        } else {
            remove_mcp_server_from_doc(&mut doc, &server.id);
        }
    }

    let new_text = doc.to_string();
    if original_content.as_deref() == Some(new_text.as_str()) {
        return Ok(());
    }
    crate::config::write_text_file(&config_path, &new_text)?;
    Ok(())
}

pub fn sync_servers_to_opencode(servers: &HashMap<String, McpServer>) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::OpenCode) {
        return Ok(());
    }
    let mut updates = Vec::new();
    let mut removals = Vec::new();
    for server in servers.values() {
        if server.apps.is_enabled_for(&AppType::OpenCode) {
            let spec = convert_to_opencode_mcp_spec(&server.server)?;
            updates.push((server.id.as_str(), spec));
        } else {
            removals.push(server.id.as_str());
        }
    }
    crate::opencode_config::sync_mcp_servers_batch(&updates, &removals)
}

pub fn sync_servers_to_hermes(servers: &HashMap<String, McpServer>) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Hermes) {
        return Ok(());
    }
    if !should_sync_hermes_mcp() {
        return Ok(());
    }

    let mut prepared_updates = Vec::new();
    let mut removals = Vec::new();
    for server in servers.values() {
        if server.apps.is_enabled_for(&AppType::Hermes) {
            let hermes_spec = convert_to_hermes_mcp_spec(&server.server)?;
            prepared_updates.push((server.id.as_str(), hermes_spec, &server.server));
        } else {
            removals.push(server.id.as_str());
        }
    }

    crate::hermes_config::update_mcp_servers_yaml(|yaml_servers| {
        for (id, hermes_spec, unified_spec) in &prepared_updates {
            let id_yaml = serde_yaml::Value::String((*id).to_string());
            let merged_json = if let Some(existing_yaml) = yaml_servers.get(&id_yaml) {
                let existing_json = crate::hermes_config::yaml_to_json(existing_yaml)?;
                merge_into_existing_entry(&existing_json, hermes_spec, unified_spec)
            } else {
                hermes_spec.clone()
            };
            let merged_yaml_value = crate::hermes_config::json_to_yaml(&merged_json)?;
            yaml_servers.insert(id_yaml, merged_yaml_value);
        }
        for id in &removals {
            yaml_servers.remove(serde_yaml::Value::String((*id).to_string()));
        }
        Ok(())
    })
}

/// Import MCP servers from the Hermes `mcp_servers:` section into the
/// unified store.
pub fn import_from_hermes(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    use crate::app_config::{McpApps, McpServer};

    let yaml_map = crate::hermes_config::get_mcp_servers_yaml()?;
    if yaml_map.is_empty() {
        return Ok(0);
    }

    if config.mcp.servers.is_none() {
        config.mcp.servers = Some(HashMap::new());
    }
    let servers = config.mcp.servers.as_mut().unwrap();

    let mut changed = 0usize;
    let mut errors = Vec::new();

    for (key, spec_yaml) in &yaml_map {
        let id = match key.as_str() {
            Some(s) => s.to_string(),
            None => {
                log::warn!("Skipping Hermes MCP server with non-string key");
                continue;
            }
        };

        let spec_json = match crate::hermes_config::yaml_to_json(spec_yaml) {
            Ok(j) => j,
            Err(e) => {
                log::warn!("Skipping Hermes MCP '{id}': YAML->JSON conversion failed: {e}");
                errors.push(format!("{id}: {e}"));
                continue;
            }
        };

        let unified_spec = match convert_from_hermes_mcp_spec(&id, &spec_json) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("Skipping invalid Hermes MCP '{id}': {e}");
                errors.push(format!("{id}: {e}"));
                continue;
            }
        };

        if let Err(e) = validate_server_spec(&unified_spec) {
            log::warn!("Skipping MCP '{id}' that remained invalid after conversion: {e}");
            errors.push(format!("{id}: {e}"));
            continue;
        }

        if let Some(existing) = servers.get_mut(&id) {
            if !existing.apps.hermes {
                existing.apps.hermes = true;
                changed += 1;
                log::info!("MCP server '{id}' enabled for Hermes");
            }
        } else {
            servers.insert(
                id.clone(),
                McpServer {
                    id: id.clone(),
                    name: id.clone(),
                    server: unified_spec,
                    apps: McpApps {
                        claude: false,
                        codex: false,
                        gemini: false,
                        opencode: false,
                        hermes: true,
                        agy: false,
                    },
                    description: None,
                    homepage: None,
                    docs: None,
                    tags: Vec::new(),
                },
            );
            changed += 1;
            log::info!("Imported new MCP server '{id}' from Hermes");
        }
    }

    if !errors.is_empty() {
        log::warn!(
            "Hermes MCP import finished with {} failure(s): {:?}",
            errors.len(),
            errors
        );
    }

    Ok(changed)
}

// ============================================================================
// Antigravity MCP sync / remove / import (`~/.gemini/config/mcp_config.json`)
// ============================================================================

const AGY_MCP_TRANSPORT_FIELDS: [&str; 6] = ["command", "args", "env", "url", "headers", "type"];

fn agy_mcp_config_path() -> std::path::PathBuf {
    crate::agy_config::customizations_dir().join("mcp_config.json")
}

fn read_agy_mcp_doc(path: &std::path::Path) -> Result<Value, AppError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({ "mcpServers": {} }))
        }
        Err(e) => return Err(AppError::io(path, e)),
    };
    // Antigravity may create an empty 0-byte mcp_config.json on first run.
    if text.trim().is_empty() {
        return Ok(json!({ "mcpServers": {} }));
    }
    let value: Value = serde_json::from_str(&text).map_err(|e| AppError::json(path, e))?;
    if !value.is_object() || value.get("mcpServers").is_some_and(|v| !v.is_object()) {
        return Err(AppError::Config(
            "Antigravity mcp_config.json must be a JSON object with an object `mcpServers` field"
                .to_string(),
        ));
    }
    Ok(value)
}

fn agy_unified_spec(native: &Value) -> Value {
    let mut spec = native.clone();
    if let Some(url) = spec.get("serverUrl").cloned() {
        if spec.get("url").is_none() {
            spec["url"] = url;
        }
        if let Some(obj) = spec.as_object_mut() {
            obj.remove("serverUrl");
        }
    }
    if spec["type"] == "streamable-http"
        || (spec.is_object() && spec.get("type").is_none() && spec.get("url").is_some())
    {
        spec["type"] = json!("http");
    } else if spec.is_object() && spec.get("type").is_none() && spec.get("command").is_some() {
        spec["type"] = json!("stdio");
    }
    spec
}

#[derive(Clone, Copy)]
enum AgyMcpChange<'a> {
    Upsert(&'a Value),
    Remove,
}

pub(crate) fn validate_agy_mcp_entry(spec: &Value) -> Result<(), AppError> {
    if spec.get("type").and_then(Value::as_str) == Some("sse") {
        return Err(AppError::McpValidation(
            "Antigravity supports stdio and streamable HTTP, not SSE".to_string(),
        ));
    }
    let unified = agy_unified_spec(spec);
    validate_server_spec(&unified)
}

fn apply_agy_mcp_entry(
    servers: &mut serde_json::Map<String, Value>,
    id: &str,
    change: AgyMcpChange<'_>,
) -> Result<(), AppError> {
    match change {
        AgyMcpChange::Upsert(spec) => {
            validate_agy_mcp_entry(spec)?;
            let unified = agy_unified_spec(spec);
            let mut merged = servers.get(id).cloned().unwrap_or_else(|| json!({}));
            let object = merged
                .as_object_mut()
                .ok_or_else(|| AppError::Config(format!("Invalid Antigravity MCP entry '{id}'")))?;
            for field in AGY_MCP_TRANSPORT_FIELDS {
                object.remove(field);
            }
            if let Some(unified_obj) = unified.as_object() {
                object.extend(unified_obj.clone());
            }
            object.remove("enabled");
            object.remove("serverUrl");
            object.remove("type");
            object.insert("disabled".into(), json!(false));
            servers.insert(id.to_string(), merged);
        }
        AgyMcpChange::Remove => {
            servers.remove(id);
        }
    }
    Ok(())
}

fn write_agy_mcp_doc(path: &std::path::Path, document: &Value) -> Result<(), AppError> {
    let serialized = serde_json::to_string_pretty(document)
        .map_err(|e| AppError::Config(format!("Failed to serialize Antigravity MCP JSON: {e}")))?;
    crate::config::atomic_write_private(path, serialized.as_bytes())
}

pub fn sync_single_server_to_agy(
    _config: &MultiAppConfig,
    id: &str,
    server_spec: &Value,
) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Agy) {
        return Ok(());
    }
    let path = agy_mcp_config_path();
    let mut document = read_agy_mcp_doc(&path)?;
    if document.get("mcpServers").is_none() {
        document["mcpServers"] = json!({});
    }
    let servers = document["mcpServers"]
        .as_object_mut()
        .ok_or_else(|| AppError::Config("Invalid Antigravity mcpServers object".into()))?;
    apply_agy_mcp_entry(servers, id, AgyMcpChange::Upsert(server_spec))?;
    write_agy_mcp_doc(&path, &document)
}

pub fn remove_server_from_agy(id: &str) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Agy) {
        return Ok(());
    }
    let path = agy_mcp_config_path();
    if !path.exists() {
        return Ok(());
    }
    let mut document = read_agy_mcp_doc(&path)?;
    if let Some(servers) = document
        .get_mut("mcpServers")
        .and_then(Value::as_object_mut)
    {
        if servers.remove(id).is_some() {
            write_agy_mcp_doc(&path, &document)?;
        }
    }
    Ok(())
}

pub fn sync_servers_to_agy(servers: &HashMap<String, McpServer>) -> Result<(), AppError> {
    if !crate::sync_policy::should_sync_live(&AppType::Agy) {
        return Ok(());
    }
    let path = agy_mcp_config_path();
    let mut document = read_agy_mcp_doc(&path)?;
    if document.get("mcpServers").is_none() {
        document["mcpServers"] = json!({});
    }
    let map = document["mcpServers"]
        .as_object_mut()
        .ok_or_else(|| AppError::Config("Invalid Antigravity mcpServers object".into()))?;
    for server in servers.values() {
        if server.apps.is_enabled_for(&AppType::Agy) {
            apply_agy_mcp_entry(map, &server.id, AgyMcpChange::Upsert(&server.server))?;
        } else {
            apply_agy_mcp_entry(map, &server.id, AgyMcpChange::Remove)?;
        }
    }
    write_agy_mcp_doc(&path, &document)
}

pub fn import_from_agy(config: &mut MultiAppConfig) -> Result<usize, AppError> {
    use crate::app_config::{McpApps, McpServer};

    let path = agy_mcp_config_path();
    if !path.exists() {
        return Ok(0);
    }
    let document = read_agy_mcp_doc(&path)?;
    let Some(native_servers) = document.get("mcpServers").and_then(Value::as_object) else {
        return Ok(0);
    };
    if native_servers.is_empty() {
        return Ok(0);
    }

    if config.mcp.servers.is_none() {
        config.mcp.servers = Some(HashMap::new());
    }
    let servers = config.mcp.servers.as_mut().unwrap();
    let mut changed = 0usize;

    for (id, native) in native_servers {
        let mut spec = agy_unified_spec(native);
        if validate_server_spec(&spec).is_err() {
            log::warn!("Skipping invalid Antigravity MCP server '{id}' during import");
            continue;
        }
        let enabled = native
            .get("disabled")
            .and_then(Value::as_bool)
            .map(|disabled| !disabled)
            .unwrap_or(true);
        if let Some(obj) = spec.as_object_mut() {
            obj.remove("disabled");
        }
        if let Some(existing) = servers.get_mut(id) {
            if !existing.apps.agy && enabled {
                existing.apps.agy = true;
                changed += 1;
            }
        } else {
            servers.insert(
                id.clone(),
                McpServer {
                    id: id.clone(),
                    name: id.clone(),
                    server: spec,
                    apps: McpApps {
                        agy: enabled,
                        ..Default::default()
                    },
                    description: None,
                    homepage: None,
                    docs: None,
                    tags: Vec::new(),
                },
            );
            changed += 1;
        }
    }

    Ok(changed)
}

#[cfg(test)]
mod codex_mcp_tests {
    use super::*;

    #[test]
    fn upsert_normalizes_non_table_mcp_servers_without_panicking() {
        for malformed in [
            "mcp_servers = \"x\"\n",
            "mcp_servers = []\n",
            "mcp_servers = 42\n",
        ] {
            let mut doc = malformed
                .parse::<toml_edit::DocumentMut>()
                .expect("fixture parses");
            let table = json_server_to_toml_table(&json!({
                "type": "stdio",
                "command": "npx"
            }))
            .expect("server table");

            upsert_mcp_server_table(&mut doc, "echo", table)
                .unwrap_or_else(|error| panic!("upsert must not fail for {malformed:?}: {error}"));

            let servers = doc
                .get("mcp_servers")
                .and_then(toml_edit::Item::as_table_like)
                .expect("mcp_servers must be normalized to a table");
            assert!(servers.contains_key("echo"));
        }
    }

    #[test]
    fn upsert_preserves_existing_servers_in_a_valid_table() {
        let mut doc = "[mcp_servers.keep]\ncommand = \"keep\"\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");
        let table = json_server_to_toml_table(&json!({
            "type": "stdio",
            "command": "npx"
        }))
        .expect("server table");

        upsert_mcp_server_table(&mut doc, "added", table).expect("upsert");

        let servers = doc
            .get("mcp_servers")
            .and_then(toml_edit::Item::as_table_like)
            .expect("table");
        assert!(servers.contains_key("keep"), "existing server must survive");
        assert!(servers.contains_key("added"));
    }

    #[test]
    fn upsert_preserves_existing_servers_in_an_inline_table() {
        let mut doc = "mcp_servers = { keep = { command = \"keep\" } }\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");
        let table = json_server_to_toml_table(&json!({
            "type": "stdio",
            "command": "npx"
        }))
        .expect("server table");

        upsert_mcp_server_table(&mut doc, "added", table).expect("upsert");

        let servers = doc
            .get("mcp_servers")
            .and_then(toml_edit::Item::as_table_like)
            .expect("inline table");
        assert!(servers.contains_key("keep"), "existing server must survive");
        assert!(servers.contains_key("added"));
    }

    #[test]
    fn remove_deletes_from_inline_table_form_too() {
        let mut doc = "mcp_servers = { drop = { command = \"x\" }, keep = { command = \"y\" } }\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");

        remove_mcp_server_from_doc(&mut doc, "drop");

        let servers = doc
            .get("mcp_servers")
            .and_then(toml_edit::Item::as_table_like)
            .expect("mcp_servers must still be table-like");
        assert!(!servers.contains_key("drop"));
        assert!(servers.contains_key("keep"), "siblings must survive");
    }

    #[test]
    fn remove_is_a_noop_on_non_table_mcp_servers() {
        let mut doc = "mcp_servers = 42\n"
            .parse::<toml_edit::DocumentMut>()
            .expect("fixture parses");

        remove_mcp_server_from_doc(&mut doc, "whatever");

        assert_eq!(doc.to_string(), "mcp_servers = 42\n");
    }

    #[test]
    fn codex_toml_omits_unsupported_type_field() {
        // Codex rejects `mcp_servers.<id>.type` under `--strict-config` and warns
        // about it otherwise; the transport is inferred from `command` / `url`.
        for (spec, expect_command, expect_url) in [
            (
                json!({ "type": "stdio", "command": "npx", "args": ["-y", "x"] }),
                true,
                false,
            ),
            (json!({ "command": "npx" }), true, false),
            (
                json!({ "type": "http", "url": "https://mcp.example.com/mcp" }),
                false,
                true,
            ),
            (
                json!({ "type": "sse", "url": "https://mcp.example.com/sse" }),
                false,
                true,
            ),
        ] {
            let table = json_server_to_toml_table(&spec).expect("server table");
            assert!(
                table.get("type").is_none(),
                "`type` must not be written to Codex TOML for {spec}"
            );
            assert_eq!(table.contains_key("command"), expect_command, "{spec}");
            assert_eq!(table.contains_key("url"), expect_url, "{spec}");
        }
    }

    #[test]
    fn http_headers_are_only_written_to_codex_http_headers() {
        let table = json_server_to_toml_table(&json!({
            "type": "http",
            "url": "https://mcp.example.com",
            "headers": {
                "Authorization": "Bearer top-secret",
                "X-Api-Key": "also-secret"
            },
            "timeout": 30
        }))
        .expect("server table");

        let headers = table
            .get("http_headers")
            .and_then(toml_edit::Item::as_table)
            .expect("Codex http_headers table should be written");
        assert_eq!(
            headers
                .get("Authorization")
                .and_then(toml_edit::Item::as_str),
            Some("Bearer top-secret")
        );
        assert!(
            table.get("headers").is_none(),
            "legacy headers must not be emitted a second time"
        );
        assert_eq!(
            table.get("timeout").and_then(toml_edit::Item::as_integer),
            Some(30)
        );
    }
}

#[cfg(test)]
mod hermes_mcp_tests {
    use super::*;

    #[test]
    fn convert_stdio_to_hermes() {
        let spec = json!({
            "type": "stdio",
            "command": "npx",
            "args": ["-y", "@modelcontextprotocol/server-filesystem"],
            "env": { "HOME": "/Users/test" }
        });
        let result = convert_to_hermes_mcp_spec(&spec).unwrap();
        assert!(result.get("type").is_none());
        assert_eq!(result["command"], "npx");
        assert_eq!(result["args"][0], "-y");
        assert_eq!(result["env"]["HOME"], "/Users/test");
        assert_eq!(result["enabled"], true);
    }

    #[test]
    fn convert_sse_to_hermes() {
        let spec = json!({
            "type": "sse",
            "url": "https://example.com/mcp",
            "headers": { "Authorization": "Bearer xxx" }
        });
        let result = convert_to_hermes_mcp_spec(&spec).unwrap();
        assert!(result.get("type").is_none());
        assert!(result.get("transport").is_none());
        assert_eq!(result["url"], "https://example.com/mcp");
        assert_eq!(result["headers"]["Authorization"], "Bearer xxx");
        assert_eq!(result["enabled"], true);
    }

    #[test]
    fn convert_stdio_empty_collections_are_omitted() {
        let spec = json!({
            "type": "stdio",
            "command": "node",
            "args": [],
            "env": {}
        });
        let result = convert_to_hermes_mcp_spec(&spec).unwrap();
        assert_eq!(result["command"], "node");
        assert!(result.get("args").is_none());
        assert!(result.get("env").is_none());
    }

    #[test]
    fn convert_from_hermes_stdio_strips_extras() {
        let spec = json!({
            "command": "npx",
            "args": ["-y", "x"],
            "env": { "HOME": "/Users/test" },
            "enabled": true,
            "timeout": 30,
            "connect_timeout": 10,
            "tools": { "include": ["read_file"] },
            "sampling": { "enabled": true }
        });
        let result = convert_from_hermes_mcp_spec("fs", &spec).unwrap();
        assert_eq!(result["type"], "stdio");
        assert_eq!(result["command"], "npx");
        assert!(result.get("enabled").is_none());
        assert!(result.get("timeout").is_none());
        assert!(result.get("connect_timeout").is_none());
        assert!(result.get("tools").is_none());
        assert!(result.get("sampling").is_none());
    }

    #[test]
    fn convert_from_hermes_http_strips_extras_and_auth() {
        let spec = json!({
            "url": "https://mcp.example.com",
            "auth": "oauth",
            "enabled": true,
            "timeout": 60
        });
        let result = convert_from_hermes_mcp_spec("remote", &spec).unwrap();
        assert_eq!(result["type"], "http");
        assert_eq!(result["url"], "https://mcp.example.com");
        assert!(
            result.get("auth").is_none(),
            "auth must be stripped on import"
        );
        assert!(result.get("enabled").is_none());
    }

    #[test]
    fn test_convert_hermes_sse_transport_to_unified() {
        let spec = json!({
            "url": "https://example.com/sse",
            "transport": "sse",
            "enabled": true
        });

        let unified = convert_from_hermes_mcp_spec("legacy-server", &spec).unwrap();
        assert_eq!(unified["type"], "sse");
        assert!(unified.get("transport").is_none());
    }

    #[test]
    fn test_merge_keeps_hermes_sse_transport_while_server_is_sse() {
        let existing = json!({
            "url": "https://example.com/sse",
            "transport": "sse",
            "enabled": true
        });
        let server_spec = json!({ "type": "sse", "url": "https://example.com/sse" });

        let hermes_spec = convert_to_hermes_mcp_spec(&server_spec).unwrap();
        let merged = merge_into_existing_entry(&existing, &hermes_spec, &server_spec);
        assert_eq!(merged["url"], "https://example.com/sse");
        assert_eq!(merged["transport"], "sse");
    }

    #[test]
    fn test_merge_does_not_add_transport_to_rows_stored_as_sse() {
        let existing = json!({
            "url": "https://mcp.notion.com/mcp",
            "enabled": true,
            "timeout": 30
        });
        let server_spec = json!({ "type": "sse", "url": "https://mcp.notion.com/mcp" });

        let hermes_spec = convert_to_hermes_mcp_spec(&server_spec).unwrap();
        let merged = merge_into_existing_entry(&existing, &hermes_spec, &server_spec);
        assert_eq!(merged["url"], "https://mcp.notion.com/mcp");
        assert_eq!(merged["timeout"], 30);
        assert!(merged.get("transport").is_none());
    }

    #[test]
    fn test_merge_drops_sse_transport_when_server_is_http() {
        let existing = json!({
            "url": "https://example.com/mcp",
            "transport": "sse",
            "enabled": true
        });
        let server_spec = json!({ "type": "http", "url": "https://example.com/mcp" });

        let hermes_spec = convert_to_hermes_mcp_spec(&server_spec).unwrap();
        let merged = merge_into_existing_entry(&existing, &hermes_spec, &server_spec);
        assert!(merged.get("transport").is_none());
    }

    #[test]
    fn convert_opencode_remote_imports_as_streamable_http() {
        let spec = json!({
            "type": "remote",
            "url": "https://example.com/mcp",
            "headers": { "Authorization": "Bearer xxx" },
            "enabled": true
        });
        let result = convert_from_opencode_mcp_spec(&spec).unwrap();
        assert_eq!(result["type"], "http");
        assert_eq!(result["url"], "https://example.com/mcp");
        assert_eq!(result["headers"]["Authorization"], "Bearer xxx");
    }

    #[test]
    fn convert_from_hermes_missing_endpoint_errors() {
        let spec = json!({ "enabled": true, "timeout": 30 });
        assert!(convert_from_hermes_mcp_spec("bad", &spec).is_err());
    }

    #[test]
    fn merge_preserves_hermes_extra_fields() {
        let existing = json!({
            "command": "old-cmd",
            "args": ["old-arg"],
            "enabled": true,
            "timeout": 30,
            "connect_timeout": 10,
            "tools": { "include": ["read_file"] },
            "sampling": { "enabled": true }
        });
        let new_spec = json!({
            "command": "new-cmd",
            "args": ["new-arg"],
            "env": { "KEY": "value" },
            "enabled": true
        });
        let merged = merge_hermes_spec(&existing, &new_spec);
        assert_eq!(merged["command"], "new-cmd");
        assert_eq!(merged["args"][0], "new-arg");
        assert_eq!(merged["env"]["KEY"], "value");
        assert_eq!(merged["timeout"], 30);
        assert_eq!(merged["connect_timeout"], 10);
        assert_eq!(merged["tools"]["include"][0], "read_file");
        assert_eq!(merged["sampling"]["enabled"], true);
    }

    #[test]
    fn merge_preserves_auth_field_on_roundtrip() {
        let existing = json!({
            "url": "https://mcp.example.com",
            "auth": "oauth",
            "enabled": true
        });
        let new_spec = json!({
            "url": "https://mcp.example.com/updated",
            "headers": { "X-Trace": "abc" },
            "enabled": true
        });
        let merged = merge_hermes_spec(&existing, &new_spec);
        assert_eq!(merged["url"], "https://mcp.example.com/updated");
        assert_eq!(merged["headers"]["X-Trace"], "abc");
        assert_eq!(merged["auth"], "oauth");
    }

    #[cfg(unix)]
    #[test]
    #[serial_test::serial(home_settings)]
    fn batched_mcp_sync_applies_adds_and_removes_and_skips_noop_writes() {
        use crate::app_config::McpApps;
        use std::os::unix::fs::MetadataExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let _env = crate::test_support::TestEnvGuard::isolated(temp.path());

        let claude_path = temp.path().join(".claude.json");
        std::fs::write(
            &claude_path,
            serde_json::to_string_pretty(&json!({
                "mcpServers": {
                    "drop": { "command": "old" }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let codex_dir = crate::codex_config::get_codex_config_dir();
        std::fs::create_dir_all(&codex_dir).unwrap();
        let codex_path = crate::codex_config::get_codex_config_path();
        std::fs::write(&codex_path, "[mcp_servers.drop]\ncommand = \"old\"\n").unwrap();
        let gemini_dir = crate::gemini_config::get_gemini_dir();
        std::fs::create_dir_all(&gemini_dir).unwrap();
        let gemini_path = gemini_dir.join("settings.json");
        std::fs::write(
            &gemini_path,
            serde_json::to_string_pretty(&json!({
                "mcpServers": {
                    "drop": { "command": "old" }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut servers = HashMap::new();
        servers.insert(
            "keep".to_string(),
            McpServer {
                id: "keep".to_string(),
                name: "keep".to_string(),
                server: json!({ "command": "npx", "args": ["-y", "demo"] }),
                apps: McpApps {
                    claude: true,
                    codex: true,
                    gemini: true,
                    opencode: false,
                    hermes: false,
                    agy: false,
                },
                description: None,
                homepage: None,
                docs: None,
                tags: Vec::new(),
            },
        );
        servers.insert(
            "drop".to_string(),
            McpServer {
                id: "drop".to_string(),
                name: "drop".to_string(),
                server: json!({ "command": "old" }),
                apps: McpApps::default(),
                description: None,
                homepage: None,
                docs: None,
                tags: Vec::new(),
            },
        );

        sync_servers_to_claude(&servers).expect("claude batch sync");
        sync_servers_to_codex(&servers).expect("codex batch sync");
        sync_servers_to_gemini(&servers).expect("gemini batch sync");

        let claude_map = crate::claude_mcp::read_mcp_servers_map().expect("read claude");
        assert!(claude_map.contains_key("keep"));
        assert!(!claude_map.contains_key("drop"));
        let gemini_map = crate::gemini_mcp::read_mcp_servers_map().expect("read gemini");
        assert!(gemini_map.contains_key("keep"));
        assert!(!gemini_map.contains_key("drop"));
        let codex_text = std::fs::read_to_string(&codex_path).expect("read codex");
        assert!(codex_text.contains("mcp_servers.keep"));
        assert!(!codex_text.contains("mcp_servers.drop"));

        let claude_ino = std::fs::metadata(&claude_path).unwrap().ino();
        let codex_ino = std::fs::metadata(&codex_path).unwrap().ino();
        let gemini_ino = std::fs::metadata(&gemini_path).unwrap().ino();

        sync_servers_to_claude(&servers).expect("claude noop sync");
        sync_servers_to_codex(&servers).expect("codex noop sync");
        sync_servers_to_gemini(&servers).expect("gemini noop sync");

        assert_eq!(std::fs::metadata(&claude_path).unwrap().ino(), claude_ino);
        assert_eq!(std::fs::metadata(&codex_path).unwrap().ino(), codex_ino);
        assert_eq!(std::fs::metadata(&gemini_path).unwrap().ino(), gemini_ino);
    }

    #[test]
    fn agy_mcp_zero_byte_sse_rejection_server_url_and_options_preservation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp_config.json");

        // Empty 0-byte file created by Antigravity on first launch
        std::fs::write(&path, "").unwrap();
        let mut doc = read_agy_mcp_doc(&path).unwrap();
        let map = doc["mcpServers"].as_object_mut().unwrap();
        apply_agy_mcp_entry(
            map,
            "new-srv",
            AgyMcpChange::Upsert(&json!({ "command": "npx", "args": ["-y", "demo"] })),
        )
        .unwrap();
        write_agy_mcp_doc(&path, &doc).unwrap();
        let reloaded = read_agy_mcp_doc(&path).unwrap();
        assert_eq!(reloaded["mcpServers"]["new-srv"]["command"], "npx");
        assert_eq!(reloaded["mcpServers"]["new-srv"]["disabled"], false);
        assert!(reloaded["mcpServers"]["new-srv"].get("type").is_none());

        // Reject SSE without mutating existing file
        let mut sse_map = reloaded["mcpServers"].as_object().unwrap().clone();
        assert!(apply_agy_mcp_entry(
            &mut sse_map,
            "sse-srv",
            AgyMcpChange::Upsert(&json!({ "type": "sse", "url": "https://example.test/sse" })),
        )
        .is_err());

        // Preserve extra fields like `timeout` on upsert, normalize legacy `serverUrl` on import
        let mut rich_doc = json!({
            "extraRoot": 1,
            "mcpServers": {
                "managed": {
                    "serverUrl": "https://legacy.example/mcp",
                    "timeout": 3000,
                    "disabled": true
                }
            }
        });
        let imported = agy_unified_spec(&rich_doc["mcpServers"]["managed"]);
        assert_eq!(imported["url"], "https://legacy.example/mcp");
        assert_eq!(imported["type"], "http");
        assert!(imported.get("serverUrl").is_none());

        let rich_map = rich_doc["mcpServers"].as_object_mut().unwrap();
        apply_agy_mcp_entry(
            rich_map,
            "managed",
            AgyMcpChange::Upsert(&json!({ "type": "http", "url": "https://new.example/mcp" })),
        )
        .unwrap();
        assert_eq!(rich_doc["mcpServers"]["managed"]["timeout"], 3000);
        assert_eq!(rich_doc["mcpServers"]["managed"]["disabled"], false);
        assert_eq!(
            rich_doc["mcpServers"]["managed"]["url"],
            "https://new.example/mcp"
        );
        assert!(rich_doc["mcpServers"]["managed"].get("serverUrl").is_none());

        apply_agy_mcp_entry(
            rich_doc["mcpServers"].as_object_mut().unwrap(),
            "managed",
            AgyMcpChange::Remove,
        )
        .unwrap();
        assert!(rich_doc["mcpServers"].get("managed").is_none());
    }
}
