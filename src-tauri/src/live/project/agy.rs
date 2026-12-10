//! Antigravity 的直连投影：供应商行 → `~/.gemini/config/config.json` 的关键字段和独有字段。
//!
//! 第三方卡投影成 Enterprise Gateway：`gateway` 写地址、Key、协议和请求头，`models` 写这张卡
//! 限定的模型（没填就不写，agy 会向网关的 `/v1beta/models` 或 `/v1/models` 自己取列表）。
//! 官方登录卡什么都不投影：网关和 Google 登录互斥，清掉网关块，agy 就回到自己的登录。
//!
//! 行的形状沿用旧版（`env.GEMINI_API_KEY`、`env.GOOGLE_GEMINI_BASE_URL`），旧版同步过来照样
//! 能打开终端；网关独有的选项放在行的 `gateway` 对象里：
//!
//! ```json
//! { "env": { "GEMINI_API_KEY": "…", "GOOGLE_GEMINI_BASE_URL": "https://relay.example" },
//!   "gateway": { "wireProtocol": "genai", "models": ["gemini-3.8-flash"],
//!                "defaultModel": "gemini-3.8-flash",
//!                "modelOptions": { "gemini-3.8-flash": { "displayName": "Flash",
//!                    "maxTokens": 1048576, "maxOutputTokens": 65536, "supportsThinking": true,
//!                    "effortVariants": ["high"] } },
//!                "customHeaders": {}, "caCertPath": "" } }
//! ```
//!
//! 旧卡 `config.model.name` 里的是显示名（`Gemini 3.1 Pro (High)`），网关只认模型 ID，不投影。

use serde_json::{json, Map, Value};

use crate::live::floor;
use crate::live::patch::json::{ClearScope, JsonPatch};
use crate::live::patch::KeyPath;

/// 没填地址的 Key 卡走 Google 自己的 Gemini API。
pub const GOOGLE_GEMINI_API_URL: &str = "https://generativelanguage.googleapis.com";

/// 网关协议：`genai`（Gemini 原生，agy 的默认）或 `openai`（Chat Completions）。
pub const WIRE_GENAI: &str = "genai";
pub const WIRE_OPENAI: &str = "openai";

/// agy 在网关模式下把 `apiKey` 发成 `Authorization: Bearer`；只认 `x-goog-api-key` 的 Gemini
/// 中转靠这个头兜底。实测 agy 原样转发，不当作保留头丢掉。Google 自己的 API 只能发这个头，见
/// [`key_only_in_goog_header`]。
pub const GOOG_API_KEY_HEADER: &str = "x-goog-api-key";

/// 本地路由上 agy 的入口前缀：网关地址写成 `<代理地址>/agy`，agy 在后面拼 `/v1beta/...` 或
/// `/v1/...`（实测两种协议、桌面版取模型列表都保留前缀）。和 Gemini CLI 的 `/v1beta/*`
/// 分开，两个应用的路由互不影响。
pub const PROXY_PREFIX: &str = "/agy";

/// 保证 `gateway.models` 在设置了非空模型时包含该模型名，避免网关下拉框遗漏默认模型。
pub(crate) fn ensure_gateway_models_contain(gateway: &mut Map<String, Value>, model: &str) {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return;
    }
    match gateway.get_mut("models").and_then(Value::as_array_mut) {
        Some(models) => {
            if !models
                .iter()
                .any(|entry| entry.as_str().map(str::trim) == Some(trimmed))
            {
                models.push(Value::String(trimmed.to_string()));
            }
        }
        None => {
            gateway.insert("models".to_string(), json!([trimmed]));
        }
    }
}

/// 推理强度变体能用的档位，按强弱排。openai 协议原样写进 `reasoning_effort`（DeepSeek 实测
/// 都认）；genai 的 `thinkingLevel` 最高到 `XHIGH`（Gemini 4 Hydrogen / Neon），没有 `max`。
/// agy 自己的 `--effort` 只到 high。
pub const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const GENAI_EFFORT_LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// 变体模型 ID 里档位前的标记：`<模型>@effort-<档位>`。`@` 段是 CC Switch 保留的，不会和中转
/// 自己认的 `-high` 后缀真名冲突；genai 路径里 `:` 后面是方法名，所以不用 `:`。结尾必须是
/// `-<档位>`：agy CLI 的 `/effort` 只把这样的 ID 归成一组（实测 1.5.25，不看显示名）。
const EFFORT_MARKER: &str = "@effort-";

/// 直连也能分档的模型：agy 内置目录里有它们的 `<模型>-<档位>`，发请求时自己去掉后缀、换成
/// 真正的强度（CLI 1.5.25 两种协议逐档实测，桌面版 2.36.0 抽测过）。其他模型的后缀会原样发给
/// 上游，只能靠路由。这里只放实测过的，别按名字前缀放行：`gemini-3.5-flash-low`、
/// `gemini-3.1-pro-high` 发出去的模型名和强度都不对。
const DIRECT_EFFORT_MODELS: [&str; 4] = [
    "gemini-4-argon",
    "gemini-4-carbon",
    "gemini-4-hydrogen",
    "gemini-4-neon",
];

/// 直连时 `id` 能发布哪些档位（不支持的模型为空）。xhigh 只有 Hydrogen / Neon 在 genai 协议下
/// 能用：openai 协议下 agy 去掉后缀却不带 `reasoning_effort`，另外两个的 `-xhigh` 会原样发出去。
fn direct_effort_levels(id: &str, openai: bool) -> &'static [&'static str] {
    if !DIRECT_EFFORT_MODELS.contains(&id) {
        &[]
    } else if !openai && matches!(id, "gemini-4-hydrogen" | "gemini-4-neon") {
        &["low", "medium", "high", "xhigh"]
    } else {
        &["low", "medium", "high"]
    }
}

/// [`DIRECT_EFFORT_MODELS`] 的模型选项，深链接导入时自动补上；其他模型返回 `None`。和前端选预设
/// 时用的 `src/config/agyPresetModels.ts` 是同一份数据（`tests/config/agyGemini4Models.json`
/// 比对）。
pub fn gemini_4_model_options(id: &str) -> Option<Value> {
    let max_output = match id {
        "gemini-4-hydrogen" | "gemini-4-neon" => 65536,
        _ if DIRECT_EFFORT_MODELS.contains(&id) => 32768,
        _ => return None,
    };
    Some(json!({
        "maxTokens": 1048576,
        "maxOutputTokens": max_output,
        "effortVariants": direct_effort_levels(id, false),
        "supportsImages": true,
    }))
}

/// 一个供应商在 `config.json` 里拥有的键。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgyProjection {
    /// 顶层关键字段（`gateway`、`models`）。官方登录卡为空。
    pub top: Map<String, Value>,
    /// 顶层独有字段（`caCertPath`）。
    pub exclusive: Map<String, Value>,
    /// 当路由时发布的模型表：选了档位的模型换成 `<模型>@effort-<档位>` 变体，由代理去掉标记、覆盖
    /// 强度。直连不写它（上游不认带 `@` 的名字），只有 [`DIRECT_EFFORT_MODELS`] 换成 agy 自己
    /// 认的 `<模型>-<档位>`，其他模型照写原模型。
    pub route_models: Option<Value>,
}

impl AgyProjection {
    /// 从供应商行取出网关设置。`official` 为真（官方登录卡）或者没有 Key 时投影为空。
    /// 行要先经 `agy_direct` 校验（字符串、单行）。
    pub fn of(settings: &Value, official: bool) -> Self {
        let env = settings.get("env");
        let Some(key) = env_text(env, "GEMINI_API_KEY").filter(|_| !official) else {
            return Self::default();
        };
        let options = settings.get("gateway").and_then(Value::as_object);
        let protocol = wire_protocol(options);
        let url = gateway_url(
            env_text(env, "GOOGLE_GEMINI_BASE_URL")
                .as_deref()
                .unwrap_or(GOOGLE_GEMINI_API_URL),
        );

        let mut gateway = Map::new();
        gateway.insert("enabled".into(), json!(true));
        gateway.insert("url".into(), json!(url));
        let api_key = if key_only_in_goog_header(protocol, &url) {
            ""
        } else {
            key.as_str()
        };
        gateway.insert("apiKey".into(), json!(api_key));
        gateway.insert("wireProtocol".into(), json!(protocol));
        let headers = custom_headers(options, protocol, &key);
        if !headers.is_empty() {
            gateway.insert("customHeaders".into(), Value::Object(headers));
        }

        let mut top = Map::new();
        top.insert("gateway".into(), Value::Object(gateway));
        if let Some(models) = models_block(options, false) {
            top.insert("models".into(), models);
        }

        let mut exclusive = Map::new();
        if let Some(path) = option_text(options, "caCertPath") {
            exclusive.insert("caCertPath".into(), json!(path));
        }
        Self {
            top,
            exclusive,
            route_models: models_block(options, true),
        }
    }

    /// 官方登录：不写网关。
    pub fn is_login(&self) -> bool {
        self.top.is_empty()
    }

    /// 网关协议（官方登录卡为 `None`）。
    pub fn wire_protocol(&self) -> Option<&str> {
        self.top.get("gateway")?.get("wireProtocol")?.as_str()
    }

    /// 路由模式写进 `config.json` 的契约：网关指向本地路由的 [`PROXY_PREFIX`]，Key 换成占位符，
    /// 协议跟 `route`（路由那家的直连投影）。
    ///
    /// - 请求头、CA 证书是到上游的设置，由代理转发时加，不写进客户端，换路由时契约也就不跟着变。
    /// - genai 不写 `models`：agy 向网关取列表，代理现场返回路由那家的（实测 agy 1.5.20 的 genai
    ///   网关发现认显示名、上下文、输出上限和 `thinking`），同协议换路由永远不碰文件。
    /// - openai 照写模型表（含推理强度变体）：实测它的网关发现只认 id，模型选项会丢。
    pub fn proxy_contract(route: &Self, proxy_url: &str, token: &str) -> Self {
        let protocol = route.wire_protocol().unwrap_or(WIRE_GENAI);
        let mut gateway = Map::new();
        gateway.insert("enabled".into(), json!(true));
        gateway.insert(
            "url".into(),
            json!(format!("{}{PROXY_PREFIX}", proxy_url.trim_end_matches('/'))),
        );
        gateway.insert("apiKey".into(), json!(token));
        gateway.insert("wireProtocol".into(), json!(protocol));
        let mut top = Map::new();
        top.insert("gateway".into(), Value::Object(gateway));
        if protocol == WIRE_OPENAI {
            if let Some(models) = &route.route_models {
                top.insert("models".into(), models.clone());
            }
        }
        Self {
            top,
            exclusive: Map::new(),
            route_models: None,
        }
    }

    /// 聚合模式：其余成员发布的模型条目接在契约模型表的后面（只有 openai 契约有模型表；genai
    /// 的由代理现场返回，见 [`genai_model_list`]）。
    pub fn append_stack_models(&mut self, entries: &[Value]) {
        if entries.is_empty() || self.wire_protocol() != Some(WIRE_OPENAI) {
            return;
        }
        if let Some(list) = self
            .top
            .get_mut("models")
            .and_then(|models| models.get_mut("list"))
            .and_then(Value::as_array_mut)
        {
            list.extend(entries.iter().cloned());
        }
    }

    fn set_entries(&self) -> Vec<(KeyPath, Value)> {
        self.top
            .iter()
            .chain(&self.exclusive)
            .map(|(key, value)| (KeyPath::new(&[key]), value.clone()))
            .collect()
    }
}

/// 直连切换的补丁：清掉 live 里的关键字段、写目标的，再删掉 `prev`（live 现在对应的那家）
/// 带进来、值没被改过的独有字段。
pub fn direct_patch(prev: Option<&AgyProjection>, target: &AgyProjection) -> JsonPatch {
    let outgoing = prev
        .into_iter()
        .flat_map(|prev| &prev.exclusive)
        .map(|(key, value)| (KeyPath::new(&[key]), vec![value.clone()]));
    JsonPatch {
        clear: vec![ClearScope {
            parent: KeyPath::root(),
            is_floor: floor::agy_floor_top,
        }],
        set: target.set_entries(),
        remove_if: outgoing.collect(),
        ..JsonPatch::default()
    }
}

fn env_text(env: Option<&Value>, key: &str) -> Option<String> {
    trimmed(env?.get(key)?)
}

fn option_text(options: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    trimmed(options?.get(key)?)
}

fn trimmed(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn wire_protocol(options: Option<&Map<String, Value>>) -> &'static str {
    match option_text(options, "wireProtocol").as_deref() {
        Some(WIRE_OPENAI) => WIRE_OPENAI,
        _ => WIRE_GENAI,
    }
}

/// agy 自己在地址后面拼 `/v1/chat/completions` 或 `/v1beta/models/...`：用户照中转文档
/// 填了带版本的地址时去掉版本段，否则会拼成 `/v1/v1/...`。
pub fn gateway_url(raw: &str) -> String {
    let mut url = raw.trim().trim_end_matches('/').to_string();
    for suffix in ["/v1beta", "/v1"] {
        if let Some(stripped) = url.strip_suffix(suffix) {
            url = stripped.trim_end_matches('/').to_string();
            break;
        }
    }
    url
}

/// Google 自己的 Gemini API 走 genai 时，Key 只能放在 `x-goog-api-key` 里，`apiKey` 写空串：它把
/// `Authorization: Bearer` 当 OAuth 令牌校验，同时带着正确的 `x-goog-api-key` 也照样 401
/// （#10365）。`apiKey` 为空时 agy 不发 `Authorization`，网关照常启用。第三方中转两个头都发，不变。
pub fn key_only_in_goog_header(protocol: &str, url: &str) -> bool {
    protocol == WIRE_GENAI
        && url::Url::parse(url)
            .is_ok_and(|url| url.host_str() == Some("generativelanguage.googleapis.com"))
}

fn custom_headers(
    options: Option<&Map<String, Value>>,
    protocol: &str,
    key: &str,
) -> Map<String, Value> {
    let mut headers: Map<String, Value> = user_headers(options)
        .into_iter()
        .map(|(name, value)| (name, json!(value)))
        .collect();
    let has_goog_key = headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case(GOOG_API_KEY_HEADER));
    if protocol == WIRE_GENAI && !has_goog_key {
        headers.insert(GOOG_API_KEY_HEADER.into(), json!(key));
    }
    headers
}

/// 选了推理强度档位的模型换成它的变体。`route` 决定发布哪些档位、ID 怎么写（见
/// [`AgyProjection::route_models`]）。
fn models_block(options: Option<&Map<String, Value>>, route: bool) -> Option<Value> {
    let mut ids: Vec<String> = Vec::new();
    for id in options?
        .get("models")?
        .as_array()?
        .iter()
        .filter_map(trimmed)
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let first = ids.first()?.clone();
    let default = option_text(options, "defaultModel")
        .filter(|id| ids.contains(id))
        .unwrap_or(first);
    let per_model = options.and_then(|options| options.get("modelOptions"));
    let openai = wire_protocol(options) == WIRE_OPENAI;
    let mut list: Vec<Value> = Vec::new();
    let mut default_id = default.clone();
    for id in &ids {
        let own = per_model.and_then(|all| all.get(id));
        let entry = model_entry(id, own, !openai);
        let levels: &[&str] = match (route, openai) {
            (false, _) => direct_effort_levels(id, openai),
            (true, true) => &EFFORT_LEVELS,
            (true, false) => &GENAI_EFFORT_LEVELS,
        };
        let picked = own
            .and_then(|own| own.get("effortVariants"))
            .and_then(Value::as_array);
        let chosen: Vec<&str> = levels
            .iter()
            .copied()
            .filter(|level| {
                picked.is_some_and(|picked| picked.iter().any(|v| v.as_str() == Some(level)))
            })
            .collect();
        if chosen.is_empty() {
            list.push(entry);
            continue;
        }
        // 有变体就不发原模型：桌面版只把 `<主干> (<档位>)` 收进一行，原模型名不带档位，
        // 会单独多出一行。默认模型改指它的默认档位。
        let marker = if route { EFFORT_MARKER } else { "-" };
        if *id == default {
            let level = default_effort(own, &chosen);
            default_id = format!("{id}{marker}{level}");
        }
        list.extend(
            chosen
                .iter()
                // 直连的变体 ID 可能和用户自己列的同名（`gemini-4-argon-high`），以用户列的为准。
                .filter(|level| !ids.contains(&format!("{id}{marker}{level}")))
                .map(|level| variant_entry(&entry, id, marker, level)),
        );
    }
    Some(json!({ "defaultModelId": default_id, "list": list }))
}

/// 模型的默认档位：模型选项 `defaultEffort` 选的（要在发布的档位里），没选按 medium、high、
/// 第一个档位的顺序取。`chosen` 非空。
fn default_effort<'a>(own: Option<&Value>, chosen: &[&'a str]) -> &'a str {
    let picked = own
        .and_then(|own| own.get("defaultEffort"))
        .and_then(Value::as_str);
    [picked, Some("medium"), Some("high")]
        .into_iter()
        .flatten()
        .find_map(|level| chosen.iter().copied().find(|c| *c == level))
        .unwrap_or(chosen[0])
}

/// 推理强度变体的条目：沿用原模型的选项，ID 加 `<marker><档位>`，显示名是 `<主干> (<档位>)`。
/// 直连的变体没填显示名就不写，agy 用内置目录里的名字（`Gemini 4 Argon (High)`）。
///
/// 桌面版（实测 2.36）把显示名同为 `<主干> (<档位>)`、档位是它认得的词（Low / Medium /
/// High / XHigh / Max）的模型收成一行，档位放进「Thinking effort」子菜单，同一主干至少两个
/// 才收。所以主干去掉原名末尾的档位（原名写成 `Gemini 4 Argon (Medium)` 也能收进去）；
/// 原模型不和变体一起发布（见 [`models_block`]）。
fn variant_entry(base: &Value, id: &str, marker: &str, level: &str) -> Value {
    let mut entry = base.as_object().cloned().unwrap_or_default();
    let name = entry
        .get("displayName")
        .and_then(Value::as_str)
        .or((marker == EFFORT_MARKER).then_some(id))
        .map(|name| {
            let stem = split_effort_label(name).0;
            format!("{stem} ({})", effort_label(level))
        });
    entry.insert("modelId".into(), json!(format!("{id}{marker}{level}")));
    if let Some(name) = name {
        entry.insert("displayName".into(), json!(name));
    }
    Value::Object(entry)
}

/// agy 选择器里的档位名（agy 自己的界面是英文）。xhigh 写 `XHigh`：桌面版认它（显示成
/// Extra），不认 `Extra High`。
fn effort_label(level: &str) -> &'static str {
    match level {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "XHigh",
        _ => "Max",
    }
}

/// 拆开显示名末尾的档位：`Gemini 4 Argon (Medium)` → (`Gemini 4 Argon`, ` (Medium)`)。
/// 只认桌面版认得的档位词（不分大小写），别的括号原样留在主干里。
pub fn split_effort_label(name: &str) -> (&str, &str) {
    let Some(open) = name.strip_suffix(')').and_then(|rest| rest.rfind(" (")) else {
        return (name, "");
    };
    let label = &name[open + 2..name.len() - 1];
    let known = EFFORT_LEVELS
        .into_iter()
        .any(|level| effort_label(level).eq_ignore_ascii_case(label));
    if known && open > 0 {
        name.split_at(open)
    } else {
        (name, "")
    }
}

/// 拆开变体模型 ID：`deepseek-v4@effort-high` → (`deepseek-v4`, `high`)。v4.0.46～v4.0.49 发布的
/// 是 `deepseek-v4@high`，没重启的桌面版和旧会话日志里还有，照样认。不是 CC Switch 档位的 `@` 段
/// 原样保留，比如 Vertex 的 `claude-sonnet-4@20250514`。
pub fn split_effort_marker(model: &str) -> Option<(&str, &'static str)> {
    let (base, level) = model
        .rsplit_once(EFFORT_MARKER)
        .or_else(|| model.rsplit_once('@'))?;
    let level = EFFORT_LEVELS.into_iter().find(|known| *known == level)?;
    (!base.is_empty()).then_some((base, level))
}

/// 行里配的网关协议（没配是 genai）。
pub fn row_wire_protocol(settings: &Value) -> &'static str {
    wire_protocol(settings.get("gateway").and_then(Value::as_object))
}

/// 行里用户配的请求头（去掉空名、空值）。路由模式下由代理加到上游请求上；不含直连时自动补的
/// `x-goog-api-key`（代理的适配器自己发）。
pub fn row_custom_headers(settings: &Value) -> Vec<(String, String)> {
    user_headers(settings.get("gateway").and_then(Value::as_object))
}

fn user_headers(options: Option<&Map<String, Value>>) -> Vec<(String, String)> {
    options
        .and_then(|options| options.get("customHeaders"))
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let name = name.trim();
            let value = trimmed(value)?;
            (!name.is_empty()).then(|| (name.to_string(), value))
        })
        .collect()
}

/// 路由模式下代理代答 genai 的 `GET /v1beta/models`。路由那家限定了模型时，用直连模型表的
/// 同一份数据加上推理强度变体现场返回（默认模型和它的变体在最前，agy 没有默认模型字段可读）；
/// 没限定返回 `None`，由代理转给上游自己取。字段按 Gemini API 的 `models.list` 写，实测 agy
/// 认 `displayName`、`inputTokenLimit`、`outputTokenLimit`、`thinking`。
pub fn genai_model_list(settings: &Value) -> Option<Value> {
    let block = models_block(settings.get("gateway").and_then(Value::as_object), true)?;
    let base_of =
        |id: &'_ str| split_effort_marker(id).map_or(id.to_string(), |(base, _)| base.to_string());
    let default = block
        .get("defaultModelId")
        .and_then(Value::as_str)
        .map(base_of);
    let mut entries: Vec<&Value> = block.get("list")?.as_array()?.iter().collect();
    entries
        .sort_by_key(|entry| entry.get("modelId").and_then(Value::as_str).map(base_of) != default);
    Some(json!({ "models": genai_models_of(entries.into_iter()) }))
}

/// `config.json` 的模型条目换成 Gemini API `models.list` 的形状（代答 `GET /v1beta/models` 用，
/// 聚合模式的成员模型也用它）。
pub fn genai_models_of<'a>(entries: impl Iterator<Item = &'a Value>) -> Vec<Value> {
    entries
        .filter_map(|entry| {
            let id = entry.get("modelId")?.as_str()?;
            let mut model = Map::new();
            model.insert("name".into(), json!(format!("models/{id}")));
            model.insert(
                "supportedGenerationMethods".into(),
                json!(["generateContent", "streamGenerateContent", "countTokens"]),
            );
            for (from, to) in [
                ("displayName", "displayName"),
                ("maxTokens", "inputTokenLimit"),
                ("maxOutputTokens", "outputTokenLimit"),
                ("supportsThinking", "thinking"),
            ] {
                if let Some(value) = entry.get(from) {
                    model.insert(to.into(), value.clone());
                }
            }
            Some(Value::Object(model))
        })
        .collect()
}

/// 一个 `models.list[]` 条目。字段名照抄 agy（实测 1.5.20）：
/// - `displayName`：`agy models` 和选择器里显示的名字。
/// - `maxTokens` / `maxOutputTokens`：上下文总长和输出上限。agy 不认识的模型族输出只给
///   4096；只写输出上限 agy 会直接报错，所以没有上下文时不写它（`agy_direct` 保存时已拦）。
/// - `supportsThinking`：agy 才给自定义模型开放思考强度（低 / 中 / 高）。认得的模型族
///   （Gemini 等）不标也有，标了不变。
/// - `supportsImages`：agy 才让自定义模型读图片（实测 1.5.21，#10219）。不标时 `read_file`
///   读图报 `binary file type "image/jpeg" is not supported by the current model`；认得的
///   模型族（ID 含 gemini / claude / gpt）不标也能读。只有 genai 协议真把图片发给上游
///   （`functionResponse.parts[].inlineData`）；openai 协议标了只是不报错，图片字节不发，
///   模型会以为自己看过图，所以 `images` 为假（openai）时不写，行里的值照存，换回 genai 还在。
fn model_entry(id: &str, options: Option<&Value>, images: bool) -> Value {
    let mut entry = Map::new();
    entry.insert("modelId".into(), json!(id));
    let options = options.and_then(Value::as_object);
    if let Some(name) = option_text(options, "displayName") {
        entry.insert("displayName".into(), json!(name));
    }
    let positive = |key: &str| {
        options
            .and_then(|options| options.get(key))
            .and_then(Value::as_u64)
            .filter(|value| *value > 0)
    };
    if let Some(context) = positive("maxTokens") {
        entry.insert("maxTokens".into(), json!(context));
        if let Some(output) = positive("maxOutputTokens") {
            entry.insert("maxOutputTokens".into(), json!(output));
        }
    }
    if options
        .and_then(|options| options.get("supportsThinking"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        entry.insert("supportsThinking".into(), json!(true));
    }
    if images
        && options
            .and_then(|options| options.get("supportsImages"))
            .and_then(Value::as_bool)
            == Some(true)
    {
        entry.insert("supportsImages".into(), json!(true));
    }
    Value::Object(entry)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_patch_official_clears_gateway_and_models() {
        let p = direct_patch(
            None,
            &AgyProjection::of(
                &json!({ "security": { "auth": { "selectedType": "oauth" } } }),
                true,
            ),
        );
        assert!(p.set.is_empty());
        assert_eq!(p.clear.len(), 1);
    }

    #[test]
    fn direct_patch_gateway_projects_google_header_and_default_model() {
        let proj = AgyProjection::of(
            &json!({
                "env": {
                    "GEMINI_API_KEY": "AIza-test"
                },
                "gateway": {
                    "wireProtocol": "genai",
                    "models": ["gemini-3.8-flash"],
                    "defaultModel": "gemini-3.8-flash"
                }
            }),
            false,
        );
        let gw = proj.top.get("gateway").expect("gateway object");
        assert_eq!(gw.get("enabled"), Some(&json!(true)));
        assert_eq!(gw.get("url"), Some(&json!(GOOGLE_GEMINI_API_URL)));
        assert_eq!(gw.get("apiKey"), Some(&json!("")));
        assert_eq!(gw.get("wireProtocol"), Some(&json!(WIRE_GENAI)));
        assert_eq!(
            gw.get("customHeaders")
                .and_then(|v| v.get(GOOG_API_KEY_HEADER)),
            Some(&json!("AIza-test"))
        );
        let models = proj.top.get("models").expect("models block");
        assert_eq!(
            models.get("defaultModelId"),
            Some(&json!("gemini-3.8-flash"))
        );
    }

    #[test]
    fn direct_patch_variants_build_effort_suffix_entries() {
        let proj = AgyProjection::of(
            &json!({
                "env": {
                    "GEMINI_API_KEY": "sk-test",
                    "GOOGLE_GEMINI_BASE_URL": "https://relay.example/v1"
                },
                "gateway": {
                    "wireProtocol": "openai",
                    "models": ["claude-opus-4-6"],
                    "modelOptions": {
                        "claude-opus-4-6": {
                            "displayName": "Opus 4.6",
                            "effortVariants": ["low", "high"]
                        }
                    }
                }
            }),
            false,
        );
        let gw = proj.top.get("gateway").expect("gateway object");
        assert_eq!(gw.get("url"), Some(&json!("https://relay.example")));
        assert_eq!(gw.get("apiKey"), Some(&json!("sk-test")));

        let route_models = proj.route_models.as_ref().expect("route models block");
        let list = route_models
            .get("list")
            .and_then(Value::as_array)
            .expect("list array");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["modelId"], json!("claude-opus-4-6@effort-low"));
        assert_eq!(list[1]["modelId"], json!("claude-opus-4-6@effort-high"));
        assert_eq!(
            split_effort_marker("claude-opus-4-6@effort-high"),
            Some(("claude-opus-4-6", "high"))
        );
        assert_eq!(split_effort_marker("claude-opus-4-6"), None);
    }
}
