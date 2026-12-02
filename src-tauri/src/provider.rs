use indexmap::IndexMap;
use reqwest::header::{HeaderValue, InvalidHeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use crate::app_config::AppType;

pub const CLAUDE_AUTH_TOKEN_ENV_KEY: &str = "ANTHROPIC_AUTH_TOKEN";
pub const CLAUDE_API_KEY_ENV_KEY: &str = "ANTHROPIC_API_KEY";

/// Match OpenCode Go subscription URLs. The metered Zen service has no quota API.
pub(crate) fn is_opencode_go_url(lowercase_url: &str) -> bool {
    lowercase_url.contains("opencode.ai/zen/go")
        || lowercase_url.contains("opencode.ai/inference/go")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeApiKeyField {
    AuthToken,
    ApiKey,
}

impl ClaudeApiKeyField {
    pub fn as_env_key(self) -> &'static str {
        match self {
            Self::AuthToken => CLAUDE_AUTH_TOKEN_ENV_KEY,
            Self::ApiKey => CLAUDE_API_KEY_ENV_KEY,
        }
    }

    pub fn alternate_env_key(self) -> &'static str {
        match self {
            Self::AuthToken => CLAUDE_API_KEY_ENV_KEY,
            Self::ApiKey => CLAUDE_AUTH_TOKEN_ENV_KEY,
        }
    }

    pub fn from_raw(value: &str) -> Option<Self> {
        match value {
            CLAUDE_AUTH_TOKEN_ENV_KEY => Some(Self::AuthToken),
            CLAUDE_API_KEY_ENV_KEY => Some(Self::ApiKey),
            _ => None,
        }
    }

    pub fn from_meta_and_settings(meta: Option<&ProviderMeta>, settings_config: &Value) -> Self {
        if let Some(field) = meta
            .and_then(|meta| meta.api_key_field.as_deref())
            .and_then(Self::from_raw)
        {
            return field;
        }

        if settings_config
            .get("env")
            .and_then(Value::as_object)
            .is_some_and(|env| env.contains_key(CLAUDE_API_KEY_ENV_KEY))
        {
            return Self::ApiKey;
        }

        Self::AuthToken
    }
}

// SSOT 模式：不再写供应商副本文件

/// 供应商结构体
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    #[serde(rename = "settingsConfig")]
    pub settings_config: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "websiteUrl")]
    pub website_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "createdAt")]
    pub created_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "sortIndex")]
    pub sort_index: Option<usize>,
    /// 备注信息
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// 供应商元数据（不写入 live 配置，仅存于 ~/.cc-switch/config.json）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<ProviderMeta>,
    /// 图标名称（如 "openai", "anthropic"）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// 图标颜色（Hex 格式，如 "#00A67E"）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "iconColor")]
    pub icon_color: Option<String>,
    /// 是否加入故障转移队列
    #[serde(default)]
    #[serde(rename = "inFailoverQueue")]
    pub in_failover_queue: bool,
}

impl Provider {
    /// Whether the provider form's "auth field" was explicitly set to
    /// ANTHROPIC_API_KEY. The form only persists `meta.apiKeyField` for the
    /// non-default choice, so `None` means the default ANTHROPIC_AUTH_TOKEN.
    pub fn claude_uses_api_key_field(&self) -> bool {
        self.meta
            .as_ref()
            .and_then(|m| m.api_key_field.as_deref())
            .map(|field| field.eq_ignore_ascii_case("ANTHROPIC_API_KEY"))
            .unwrap_or(false)
    }

    /// 从现有ID创建供应商
    pub fn with_id(
        id: String,
        name: String,
        settings_config: Value,
        website_url: Option<String>,
    ) -> Self {
        Self {
            id,
            name,
            settings_config,
            website_url,
            category: None,
            created_at: None,
            sort_index: None,
            notes: None,
            meta: None,
            icon: None,
            icon_color: None,
            in_failover_queue: false,
        }
    }

    /// Return the API key accepted by this provider's runtime configuration.
    ///
    /// Claude can persist either Anthropic credential field; its metadata is
    /// authoritative when both are present. Codex keeps its current canonical
    /// key under `auth`, while retaining the compatibility shapes accepted by
    /// its runtime adapter.
    pub(crate) fn configured_api_key(&self, app_type: &AppType) -> Option<String> {
        let value = match app_type {
            AppType::Claude => {
                let env = self.settings_config.get("env")?;
                let field = ClaudeApiKeyField::from_meta_and_settings(
                    self.meta.as_ref(),
                    &self.settings_config,
                );
                env.get(field.as_env_key())
                    .or_else(|| env.get(field.alternate_env_key()))
            }
            AppType::Codex => return self.configured_codex_api_key(),
            AppType::GrokBuild => {
                // Grok Build 的凭据在 `config` TOML 里：优先内联 api_key，其次
                // env_key 指名的环境变量。解析不到（含 env_key 未设置）视为
                // "没有配置凭据"，与其它应用语义一致。
                return self
                    .settings_config
                    .get("config")
                    .and_then(Value::as_str)
                    .and_then(crate::grok_config::extract_credentials)
                    .map(|(_, api_key)| api_key)
                    .map(|key| key.trim().to_string())
                    .filter(|key| !key.is_empty());
            }
            AppType::Gemini => self.settings_config.pointer("/env/GEMINI_API_KEY"),
            AppType::OpenCode => self.settings_config.pointer("/options/apiKey"),
            AppType::Hermes => self
                .settings_config
                .get("apiKey")
                .or_else(|| self.settings_config.get("api_key")),
            AppType::OpenClaw => self.settings_config.get("apiKey"),
            AppType::Pi => self.settings_config.get("apiKey"),
        };

        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    fn configured_codex_api_key(&self) -> Option<String> {
        let non_empty = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };

        non_empty(self.settings_config.pointer("/env/OPENAI_API_KEY"))
            .or_else(|| {
                self.settings_config
                    .get("auth")
                    .and_then(crate::codex_config::extract_codex_auth_api_key)
            })
            .or_else(|| {
                non_empty(
                    self.settings_config
                        .get("apiKey")
                        .or_else(|| self.settings_config.get("api_key")),
                )
            })
            .or_else(|| {
                self.settings_config
                    .get("config")
                    .filter(|config| config.is_object())
                    .and_then(|config| {
                        non_empty(config.get("api_key").or_else(|| config.get("apiKey")))
                    })
            })
            .or_else(|| {
                self.settings_config
                    .get("config")
                    .and_then(Value::as_str)
                    .and_then(crate::codex_config::extract_codex_experimental_bearer_token)
            })
    }

    pub fn is_codex_oauth(&self) -> bool {
        self.provider_type() == Some("codex_oauth")
    }

    pub fn is_codex_official(&self) -> bool {
        self.meta
            .as_ref()
            .and_then(|meta| meta.codex_official)
            .unwrap_or(false)
            || self
                .category
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("official"))
            || self
                .website_url
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("https://chatgpt.com/codex"))
            || self.name.trim().eq_ignore_ascii_case("OpenAI Official")
    }

    pub fn is_github_copilot(&self) -> bool {
        self.provider_type() == Some("github_copilot")
            || self.claude_base_url_contains("githubcopilot.com")
    }

    pub fn uses_managed_account_auth(&self) -> bool {
        self.is_github_copilot()
            || self.is_codex_oauth()
            || self.is_xai_oauth()
            || self.claude_base_url_contains("chatgpt.com/backend-api/codex")
    }

    pub fn is_xai_oauth(&self) -> bool {
        self.provider_type() == Some("xai_oauth")
    }

    fn provider_type(&self) -> Option<&str> {
        self.meta
            .as_ref()
            .and_then(|meta| meta.provider_type.as_deref())
    }

    fn claude_base_url_contains(&self, needle: &str) -> bool {
        self.settings_config
            .pointer("/env/ANTHROPIC_BASE_URL")
            .and_then(Value::as_str)
            .map(|base_url| base_url.contains(needle))
            .unwrap_or(false)
    }

    pub fn codex_fast_mode_enabled(&self) -> bool {
        self.meta
            .as_ref()
            .map(|meta| meta.codex_fast_mode_enabled())
            .unwrap_or(false)
    }

    /// Return the official subscription tool when this provider matches the
    /// desktop application's Claude/Codex/Gemini OAuth-provider rules.
    pub(crate) fn official_subscription_tool(&self, app_type: &AppType) -> Option<&'static str> {
        let tool = match app_type {
            AppType::Claude => "claude",
            AppType::Codex => "codex",
            AppType::Gemini => "gemini",
            AppType::OpenCode | AppType::Hermes | AppType::OpenClaw | AppType::Pi => return None,
            // Grok Build 官方订阅额度：grok.com gRPC-web（按 7 天窗口 tier 展示）。
            AppType::GrokBuild => "grokbuild",
        };

        if self.category.as_deref() == Some("official") {
            return Some(tool);
        }

        let is_official = match app_type {
            AppType::Claude => self
                .settings_config
                .pointer("/env/ANTHROPIC_BASE_URL")
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty()),
            AppType::Codex => {
                let is_opencode_go = self
                    .settings_config
                    .get("config")
                    .and_then(Value::as_str)
                    .and_then(crate::codex_config::extract_codex_base_url)
                    .is_some_and(|url| is_opencode_go_url(&url.to_lowercase()));
                let api_key_missing = self
                    .settings_config
                    .pointer("/auth/OPENAI_API_KEY")
                    .and_then(Value::as_str)
                    .is_none_or(|value| value.trim().is_empty());
                let bearer_token_missing = self
                    .settings_config
                    .get("config")
                    .and_then(Value::as_str)
                    .and_then(crate::codex_config::extract_codex_experimental_bearer_token)
                    .is_none_or(|value| value.trim().is_empty());
                !is_opencode_go && api_key_missing && bearer_token_missing
            }
            AppType::Gemini => {
                let api_key_missing = self
                    .settings_config
                    .pointer("/env/GEMINI_API_KEY")
                    .and_then(Value::as_str)
                    .is_none_or(|value| value.trim().is_empty());
                let base_url_missing = self
                    .settings_config
                    .pointer("/env/GOOGLE_GEMINI_BASE_URL")
                    .and_then(Value::as_str)
                    .is_none_or(|value| value.trim().is_empty());
                api_key_missing && base_url_missing
            }
            AppType::OpenCode | AppType::Hermes | AppType::OpenClaw | AppType::Pi => false,
            AppType::GrokBuild => self
                .settings_config
                .get("config")
                .and_then(Value::as_str)
                .is_some_and(crate::grok_config::is_official_live_config),
        };

        is_official.then_some(tool)
    }
}

/// 供应商管理器
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderManager {
    pub providers: IndexMap<String, Provider>,
    pub current: String,
}

/// 用量查询脚本配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageScript {
    pub enabled: bool,
    pub language: String,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// 用量查询专用的 API Key（通用模板使用）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "apiKey")]
    pub api_key: Option<String>,
    /// 用量查询专用的 Base URL（通用和 NewAPI 模板使用）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "baseUrl")]
    pub base_url: Option<String>,
    /// 访问令牌（用于需要登录的接口，NewAPI 模板使用）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "accessToken")]
    pub access_token: Option<String>,
    /// 用户ID（用于需要用户标识的接口，NewAPI 模板使用）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "userId")]
    pub user_id: Option<String>,
    /// 模板类型（用于后端判断验证规则）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "templateType")]
    pub template_type: Option<String>,
    /// 自动查询间隔（单位：分钟，0 表示禁用自动查询）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "autoQueryInterval")]
    pub auto_query_interval: Option<u64>,
    /// Coding Plan 供应商标识（如 "kimi", "zhipu", "minimax", "opencode_go"）
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "codingPlanProvider")]
    pub coding_plan_provider: Option<String>,
}

/// 用量数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageData {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "planName")]
    pub plan_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "isValid")]
    pub is_valid: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "invalidMessage")]
    pub invalid_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

/// 用量查询结果（支持多套餐）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<UsageData>>, // 支持返回多个套餐
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 供应商单独的模型测试配置
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderTestConfig {
    /// 是否启用单独配置（false 时使用全局配置）
    #[serde(default)]
    pub enabled: bool,
    /// 测试用的模型名称（覆盖全局配置）
    #[serde(rename = "testModel", skip_serializing_if = "Option::is_none")]
    pub test_model: Option<String>,
    /// 超时时间（秒）
    #[serde(rename = "timeoutSecs", skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// 测试提示词
    #[serde(rename = "testPrompt", skip_serializing_if = "Option::is_none")]
    pub test_prompt: Option<String>,
    /// 降级阈值（毫秒）
    #[serde(
        rename = "degradedThresholdMs",
        skip_serializing_if = "Option::is_none"
    )]
    pub degraded_threshold_ms: Option<u64>,
    /// 最大重试次数
    #[serde(rename = "maxRetries", skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
}

/// 供应商单独的代理配置
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderProxyConfig {
    /// 是否启用单独配置（false 时使用全局/系统代理）
    #[serde(default)]
    pub enabled: bool,
    /// 代理类型：http, https, socks5
    #[serde(rename = "proxyType", skip_serializing_if = "Option::is_none")]
    pub proxy_type: Option<String>,
    /// 代理主机
    #[serde(rename = "proxyHost", skip_serializing_if = "Option::is_none")]
    pub proxy_host: Option<String>,
    /// 代理端口
    #[serde(rename = "proxyPort", skip_serializing_if = "Option::is_none")]
    pub proxy_port: Option<u16>,
    /// 代理用户名（可选）
    #[serde(rename = "proxyUsername", skip_serializing_if = "Option::is_none")]
    pub proxy_username: Option<String>,
    /// 代理密码（可选）
    #[serde(rename = "proxyPassword", skip_serializing_if = "Option::is_none")]
    pub proxy_password: Option<String>,
}

/// 认证绑定来源
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthBindingSource {
    /// 从 provider 自身配置读取认证信息（默认）
    #[default]
    ProviderConfig,
    /// 使用托管账号认证（如 GitHub Copilot OAuth）
    ManagedAccount,
}

/// 通用认证绑定
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthBinding {
    /// 认证来源
    #[serde(default)]
    pub source: AuthBindingSource,
    /// 托管认证供应商标识（如 github_copilot）
    #[serde(rename = "authProvider", skip_serializing_if = "Option::is_none")]
    pub auth_provider: Option<String>,
    /// 托管账号 ID；为空表示跟随该认证供应商的默认账号
    #[serde(rename = "accountId", skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// Codex Responses -> Chat Completions 的 reasoning 能力描述。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct CodexChatReasoningConfig {
    #[serde(rename = "supportsThinking", skip_serializing_if = "Option::is_none")]
    pub supports_thinking: Option<bool>,
    #[serde(rename = "supportsEffort", skip_serializing_if = "Option::is_none")]
    pub supports_effort: Option<bool>,
    #[serde(rename = "thinkingParam", skip_serializing_if = "Option::is_none")]
    pub thinking_param: Option<String>,
    #[serde(rename = "effortParam", skip_serializing_if = "Option::is_none")]
    pub effort_param: Option<String>,
    #[serde(rename = "effortValueMode", skip_serializing_if = "Option::is_none")]
    pub effort_value_mode: Option<String>,
    /// 声明性字段：标注上游 reasoning 的回传位置。当前响应侧按字段兜底提取；
    /// 保留该字段用于与上游持久化 shape 对齐。
    #[serde(rename = "outputFormat", skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
    /// 运行时字段（不持久化）：当前请求模型声明的合法 effort 档位。
    /// Zen 模式用它钳制或省略 `reasoning_effort`。
    #[serde(skip)]
    pub effort_levels: Option<Vec<String>>,
}

/// Local proxy request overrides applied after route/protocol transforms.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocalProxyRequestOverrides {
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

impl LocalProxyRequestOverrides {
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty() && self.body.is_none()
    }
}

/// 供应商元数据
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderMeta {
    /// 是否在写入 live 配置时合并通用配置片段
    #[serde(
        rename = "commonConfigEnabled",
        alias = "applyCommonConfig",
        skip_serializing_if = "Option::is_none"
    )]
    pub apply_common_config: Option<bool>,
    /// Codex 官方供应商标记（官方无需填写 API Key，使用 codex login 凭证）
    #[serde(rename = "codexOfficial", skip_serializing_if = "Option::is_none")]
    pub codex_official: Option<bool>,
    /// 自定义端点列表（按 URL 去重存储）
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub custom_endpoints: HashMap<String, crate::settings::CustomEndpoint>,
    /// 用量查询脚本配置
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_script: Option<UsageScript>,
    /// 请求地址管理：测速后自动选择最佳端点
    #[serde(rename = "endpointAutoSelect", skip_serializing_if = "Option::is_none")]
    pub endpoint_auto_select: Option<bool>,
    /// 合作伙伴标记（前端使用 isPartner，保持字段名一致）
    #[serde(rename = "isPartner", skip_serializing_if = "Option::is_none")]
    pub is_partner: Option<bool>,
    /// 合作伙伴促销 key，用于识别 PackyCode 等特殊供应商
    #[serde(
        rename = "partnerPromotionKey",
        skip_serializing_if = "Option::is_none"
    )]
    pub partner_promotion_key: Option<String>,
    /// 成本倍数（用于计算实际成本）
    #[serde(rename = "costMultiplier", skip_serializing_if = "Option::is_none")]
    pub cost_multiplier: Option<String>,
    /// 计费模式来源（response/request）
    #[serde(rename = "pricingModelSource", skip_serializing_if = "Option::is_none")]
    pub pricing_model_source: Option<String>,
    /// 每日消费限额（USD）
    #[serde(rename = "limitDailyUsd", skip_serializing_if = "Option::is_none")]
    pub limit_daily_usd: Option<String>,
    /// 每月消费限额（USD）
    #[serde(rename = "limitMonthlyUsd", skip_serializing_if = "Option::is_none")]
    pub limit_monthly_usd: Option<String>,
    /// 供应商单独的模型测试配置
    #[serde(rename = "testConfig", skip_serializing_if = "Option::is_none")]
    pub test_config: Option<ProviderTestConfig>,
    /// 供应商单独的代理配置
    #[serde(rename = "proxyConfig", skip_serializing_if = "Option::is_none")]
    pub proxy_config: Option<ProviderProxyConfig>,
    /// Claude API 格式；Codex 供应商也用 `openai_chat` 标记本地 Responses ↔ Chat 路由。
    /// - "anthropic": 原生 Anthropic Messages API，直接透传
    /// - "openai_chat": OpenAI Chat Completions 格式，需要转换
    /// - "openai_responses": OpenAI Responses API 格式，需要转换
    #[serde(rename = "apiFormat", skip_serializing_if = "Option::is_none")]
    pub api_format: Option<String>,
    /// Codex Responses -> Chat Completions reasoning 能力描述。
    #[serde(rename = "codexChatReasoning", skip_serializing_if = "Option::is_none")]
    pub codex_chat_reasoning: Option<CodexChatReasoningConfig>,
    /// Codex → Anthropic path: whether to emulate the Claude Code client
    /// (User-Agent / anthropic-beta / x-app + injecting the Claude Code system
    /// prompt first line). Disabled by default; only an explicit `true` enables it.
    #[serde(
        rename = "impersonateClaudeCode",
        skip_serializing_if = "Option::is_none"
    )]
    pub impersonate_claude_code: Option<bool>,
    /// Codex → Anthropic path: override the Anthropic `max_tokens` output ceiling.
    ///
    /// Codex does not forward `model_max_output_tokens` in the Responses request,
    /// so this per-provider value takes precedence over the request and the bridge
    /// fallback. Keeping it per provider avoids hard failures on lower-ceiling
    /// models and gateways.
    #[serde(rename = "maxOutputTokens", skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// OpenAI 兼容端点使用的 prompt cache key。
    #[serde(rename = "promptCacheKey", skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<String>,
    /// Session-based prompt-cache routing for Codex Responses -> Chat conversions.
    /// "auto" enables known-compatible upstreams; "enabled" / "disabled" are overrides.
    #[serde(rename = "promptCacheRouting", skip_serializing_if = "Option::is_none")]
    pub prompt_cache_routing: Option<String>,
    /// Codex OAuth FAST mode: inject `service_tier = "priority"` for ChatGPT Codex requests.
    #[serde(rename = "codexFastMode", skip_serializing_if = "Option::is_none")]
    pub codex_fast_mode: Option<bool>,
    /// Custom User-Agent for local proxy routing.
    #[serde(rename = "customUserAgent", skip_serializing_if = "Option::is_none")]
    pub custom_user_agent: Option<String>,
    /// Local proxy request overrides applied to the transformed upstream request.
    #[serde(
        rename = "localProxyRequestOverrides",
        skip_serializing_if = "Option::is_none"
    )]
    pub local_proxy_request_overrides: Option<LocalProxyRequestOverrides>,
    /// 通用认证绑定（provider_config / managed_account）
    #[serde(rename = "authBinding", skip_serializing_if = "Option::is_none")]
    pub auth_binding: Option<AuthBinding>,
    /// Claude 认证字段名（"ANTHROPIC_AUTH_TOKEN" 或 "ANTHROPIC_API_KEY"）
    #[serde(rename = "apiKeyField", skip_serializing_if = "Option::is_none")]
    pub api_key_field: Option<String>,
    /// 是否将 base_url 视为完整 API 端点（不拼接 endpoint 路径）
    #[serde(rename = "isFullUrl", skip_serializing_if = "Option::is_none")]
    pub is_full_url: Option<bool>,
    /// 累加模式应用中，该 provider 是否已写入 live config。
    /// `None` 表示旧数据/未知状态，`Some(false)` 表示明确仅存在于数据库中。
    #[serde(rename = "liveConfigManaged", skip_serializing_if = "Option::is_none")]
    pub live_config_managed: Option<bool>,
    /// 供应商类型标识（用于特殊供应商检测）
    /// - "github_copilot": GitHub Copilot 供应商
    #[serde(rename = "providerType", skip_serializing_if = "Option::is_none")]
    pub provider_type: Option<String>,
    /// GitHub Copilot 关联账号 ID（仅 github_copilot 供应商使用）
    /// 用于多账号支持，关联到特定的 GitHub 账号
    #[serde(rename = "githubAccountId", skip_serializing_if = "Option::is_none")]
    pub github_account_id: Option<String>,
}

/// Parse the provider-level User-Agent used by proxy-related requests.
pub fn parse_custom_user_agent(
    raw: Option<&str>,
) -> Result<Option<HeaderValue>, InvalidHeaderValue> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => value.parse::<HeaderValue>().map(Some),
        None => Ok(None),
    }
}

impl ProviderMeta {
    pub fn codex_fast_mode_enabled(&self) -> bool {
        self.codex_fast_mode.unwrap_or(false)
    }

    pub fn custom_user_agent_header(&self) -> Result<Option<HeaderValue>, InvalidHeaderValue> {
        parse_custom_user_agent(self.custom_user_agent.as_deref())
    }

    pub fn managed_account_id_for(&self, auth_provider: &str) -> Option<String> {
        if let Some(binding) = self.auth_binding.as_ref() {
            if binding.source == AuthBindingSource::ManagedAccount
                && binding.auth_provider.as_deref() == Some(auth_provider)
            {
                return binding.account_id.clone();
            }
        }

        if auth_provider == "github_copilot" {
            return self.github_account_id.clone();
        }

        None
    }
}

impl ProviderManager {
    /// 获取所有供应商
    pub fn get_all_providers(&self) -> &IndexMap<String, Provider> {
        &self.providers
    }
}

/// OpenCode 供应商配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeProviderConfig {
    pub npm: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modalities: Option<Value>,
    #[serde(default)]
    pub options: OpenCodeProviderOptions,
    #[serde(default)]
    pub models: HashMap<String, OpenCodeModel>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

impl Default for OpenCodeProviderConfig {
    fn default() -> Self {
        Self {
            npm: "@ai-sdk/openai-compatible".to_string(),
            name: None,
            modalities: None,
            options: OpenCodeProviderOptions::default(),
            models: HashMap::new(),
            extra: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OpenCodeProviderOptions {
    #[serde(rename = "baseURL", skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(rename = "apiKey", skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<HashMap<String, String>>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeModel {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<OpenCodeModelLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<HashMap<String, Value>>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OpenCodeModelLimit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OpenClawProviderConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<OpenClawModelEntry>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OpenClawModelEntry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<OpenClawModelCost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OpenClawModelCost {
    pub input: f64,
    pub output: f64,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::{
        parse_custom_user_agent, AuthBinding, AuthBindingSource, LocalProxyRequestOverrides,
        OpenCodeProviderConfig, Provider, ProviderMeta,
    };
    use crate::app_config::AppType;
    use std::collections::HashMap;

    #[test]
    fn configured_api_key_uses_each_apps_canonical_field() {
        let mut provider = Provider::with_id(
            "all-apps".to_string(),
            "All Apps".to_string(),
            serde_json::json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": "stale-claude-token",
                    "ANTHROPIC_API_KEY": "claude-api-key",
                    "GEMINI_API_KEY": "gemini-api-key"
                },
                "auth": {
                    "OPENAI_API_KEY": "codex-api-key"
                },
                "options": {
                    "apiKey": "opencode-api-key"
                },
                "apiKey": "shared-top-level-key",
                "api_key": "hermes-legacy-key"
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            api_key_field: Some("ANTHROPIC_API_KEY".to_string()),
            ..Default::default()
        });

        assert_eq!(
            provider.configured_api_key(&AppType::Claude).as_deref(),
            Some("claude-api-key")
        );
        assert_eq!(
            provider.configured_api_key(&AppType::Codex).as_deref(),
            Some("codex-api-key")
        );
        assert_eq!(
            provider.configured_api_key(&AppType::Gemini).as_deref(),
            Some("gemini-api-key")
        );
        assert_eq!(
            provider.configured_api_key(&AppType::OpenCode).as_deref(),
            Some("opencode-api-key")
        );
        assert_eq!(
            provider.configured_api_key(&AppType::Hermes).as_deref(),
            Some("shared-top-level-key")
        );
        assert_eq!(
            provider.configured_api_key(&AppType::OpenClaw).as_deref(),
            Some("shared-top-level-key")
        );
    }

    #[test]
    fn configured_codex_api_key_matches_runtime_compatibility_sources() {
        let cases = [
            (
                serde_json::json!({
                    "env": {"OPENAI_API_KEY": "env-key"},
                    "auth": {"OPENAI_API_KEY": "auth-key"}
                }),
                "env-key",
            ),
            (
                serde_json::json!({"auth": {"OPENAI_API_KEY": "auth-key"}}),
                "auth-key",
            ),
            (
                serde_json::json!({"apiKey": "top-level-key"}),
                "top-level-key",
            ),
            (
                serde_json::json!({"config": {"api_key": "object-key"}}),
                "object-key",
            ),
            (
                serde_json::json!({
                    "config": r#"model_provider = "custom"

[model_providers.custom]
experimental_bearer_token = "toml-key"
"#
                }),
                "toml-key",
            ),
        ];

        for (settings, expected) in cases {
            let provider = Provider::with_id("codex".into(), "Codex".into(), settings, None);
            assert_eq!(
                provider.configured_api_key(&AppType::Codex).as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn provider_meta_serializes_upstream_common_config_key_and_accepts_legacy_alias() {
        let meta = ProviderMeta {
            apply_common_config: Some(true),
            ..Default::default()
        };

        let serialized = serde_json::to_value(&meta).expect("serialize provider meta");
        assert_eq!(serialized["commonConfigEnabled"], true);
        assert!(
            serialized.get("applyCommonConfig").is_none(),
            "serialization should prefer the upstream key name"
        );

        let deserialized: ProviderMeta = serde_json::from_value(serde_json::json!({
            "applyCommonConfig": false
        }))
        .expect("deserialize legacy alias");
        assert_eq!(deserialized.apply_common_config, Some(false));
    }

    #[test]
    fn provider_meta_round_trips_upstream_full_url_flag() {
        let meta: ProviderMeta = serde_json::from_value(serde_json::json!({
            "isFullUrl": true
        }))
        .expect("deserialize full-url flag");

        assert_eq!(meta.is_full_url, Some(true));
        let serialized = serde_json::to_value(&meta).expect("serialize provider meta");
        assert_eq!(serialized["isFullUrl"], true);
    }

    #[test]
    fn provider_meta_round_trips_codex_anthropic_options() {
        let meta = ProviderMeta {
            impersonate_claude_code: Some(true),
            max_output_tokens: Some(64_000),
            ..Default::default()
        };

        let serialized = serde_json::to_value(&meta).expect("serialize provider meta");
        assert_eq!(serialized["impersonateClaudeCode"], true);
        assert_eq!(serialized["maxOutputTokens"], 64_000);
        assert!(serialized.get("max_output_tokens").is_none());

        let parsed: ProviderMeta =
            serde_json::from_value(serialized).expect("deserialize provider meta");
        assert_eq!(parsed.impersonate_claude_code, Some(true));
        assert_eq!(parsed.max_output_tokens, Some(64_000));
    }

    #[test]
    fn provider_meta_round_trips_local_proxy_request_metadata_exactly() {
        let value = serde_json::json!({
            "customUserAgent": "Mozilla/5.0 (compatible; CC-Switch/1.0)",
            "localProxyRequestOverrides": {
                "headers": {
                    "x-tenant": "tenant-a",
                    "x-trace-mode": "verbose"
                },
                "body": {
                    "metadata": {
                        "source": "cc-switch"
                    },
                    "temperature": 0.2
                }
            }
        });

        let meta: ProviderMeta =
            serde_json::from_value(value.clone()).expect("deserialize proxy request metadata");
        assert_eq!(
            meta.custom_user_agent.as_deref(),
            Some("Mozilla/5.0 (compatible; CC-Switch/1.0)")
        );
        assert!(!meta
            .local_proxy_request_overrides
            .as_ref()
            .expect("local proxy request overrides")
            .is_empty());

        let serialized = serde_json::to_value(&meta).expect("serialize proxy request metadata");
        assert_eq!(serialized, value);
    }

    #[test]
    fn proxy_request_metadata_omits_empty_fields_exactly() {
        let empty_overrides = LocalProxyRequestOverrides::default();
        assert!(empty_overrides.is_empty());
        assert_eq!(
            serde_json::to_value(&empty_overrides).expect("serialize empty overrides"),
            serde_json::json!({})
        );

        let empty_meta = ProviderMeta::default();
        assert_eq!(
            serde_json::to_value(&empty_meta).expect("serialize empty provider meta"),
            serde_json::json!({})
        );

        let headers_only = LocalProxyRequestOverrides {
            headers: HashMap::from([("x-feature".to_string(), "enabled".to_string())]),
            body: None,
        };
        assert_eq!(
            serde_json::to_value(headers_only).expect("serialize headers-only overrides"),
            serde_json::json!({
                "headers": {
                    "x-feature": "enabled"
                }
            })
        );
    }

    #[test]
    fn custom_user_agent_parser_trims_and_validates_header_values() {
        assert!(parse_custom_user_agent(None)
            .expect("missing user agent")
            .is_none());
        assert!(parse_custom_user_agent(Some("   "))
            .expect("blank user agent")
            .is_none());
        assert_eq!(
            parse_custom_user_agent(Some("  cc-switch-cli/1.0  "))
                .expect("valid user agent")
                .and_then(|value| value.to_str().ok().map(str::to_string))
                .as_deref(),
            Some("cc-switch-cli/1.0")
        );
        assert!(parse_custom_user_agent(Some("invalid\nuser-agent")).is_err());
    }

    #[test]
    fn opencode_provider_config_without_modalities_or_extra_serializes_as_existing_shape() {
        let serialized =
            serde_json::to_string(&OpenCodeProviderConfig::default()).expect("serialize config");

        assert_eq!(
            serialized,
            r#"{"npm":"@ai-sdk/openai-compatible","options":{},"models":{}}"#
        );
    }

    #[test]
    fn opencode_provider_config_preserves_modalities_and_unknown_provider_keys() {
        let input = serde_json::json!({
            "npm": "@ai-sdk/openai-compatible",
            "options": {
                "baseURL": "https://vision.example.com/v1"
            },
            "models": {
                "vision": { "name": "Vision" }
            },
            "modalities": {
                "input": ["text", "image"],
                "output": ["text"]
            },
            "customRouting": {
                "tier": "vision"
            }
        });

        let config: OpenCodeProviderConfig =
            serde_json::from_value(input.clone()).expect("deserialize opencode config");
        let serialized = serde_json::to_value(&config).expect("serialize opencode config");

        assert_eq!(serialized["modalities"], input["modalities"]);
        assert_eq!(serialized["customRouting"], input["customRouting"]);
        assert!(serialized.get("extra").is_none());
    }

    #[test]
    fn provider_meta_managed_account_id_for_prefers_binding_and_falls_back_to_legacy_github_id() {
        let managed_meta = ProviderMeta {
            auth_binding: Some(AuthBinding {
                source: AuthBindingSource::ManagedAccount,
                auth_provider: Some("github_copilot".to_string()),
                account_id: Some("binding-account".to_string()),
            }),
            github_account_id: Some("legacy-account".to_string()),
            ..Default::default()
        };
        assert_eq!(
            managed_meta.managed_account_id_for("github_copilot"),
            Some("binding-account".to_string())
        );

        let legacy_meta = ProviderMeta {
            github_account_id: Some("legacy-account".to_string()),
            ..Default::default()
        };
        assert_eq!(
            legacy_meta.managed_account_id_for("github_copilot"),
            Some("legacy-account".to_string())
        );
        assert_eq!(legacy_meta.managed_account_id_for("other_provider"), None);

        let provider_config_meta = ProviderMeta {
            auth_binding: Some(AuthBinding {
                source: AuthBindingSource::ProviderConfig,
                auth_provider: Some("github_copilot".to_string()),
                account_id: Some("provider-config-account".to_string()),
            }),
            github_account_id: Some("legacy-account".to_string()),
            ..Default::default()
        };
        assert_eq!(
            provider_config_meta.managed_account_id_for("github_copilot"),
            Some("legacy-account".to_string())
        );
    }

    #[test]
    fn provider_managed_account_auth_detection_uses_type_or_known_endpoint() {
        let mut copilot = Provider::with_id(
            "copilot".to_string(),
            "Copilot".to_string(),
            serde_json::json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.githubcopilot.com"
                }
            }),
            None,
        );
        assert!(copilot.is_github_copilot());
        assert!(copilot.uses_managed_account_auth());

        let mut codex = Provider::with_id(
            "codex".to_string(),
            "Codex".to_string(),
            serde_json::json!({ "env": {} }),
            None,
        );
        codex.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        assert!(codex.is_codex_oauth());
        assert!(codex.uses_managed_account_auth());

        let codex_endpoint = Provider::with_id(
            "codex-endpoint".to_string(),
            "Codex Endpoint".to_string(),
            serde_json::json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex"
                }
            }),
            None,
        );
        assert!(codex_endpoint.uses_managed_account_auth());

        copilot.meta = Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            ..Default::default()
        });
        assert!(copilot.is_github_copilot());
    }

    #[test]
    fn provider_detects_codex_official_identity() {
        let mut provider = Provider::with_id(
            "openai".to_string(),
            "Third Party".to_string(),
            serde_json::json!({}),
            None,
        );
        assert!(!provider.is_codex_official());

        provider.meta = Some(ProviderMeta {
            codex_official: Some(true),
            ..Default::default()
        });
        assert!(provider.is_codex_official());

        provider.meta = None;
        provider.category = Some("Official".to_string());
        assert!(provider.is_codex_official());

        provider.category = None;
        provider.website_url = Some("https://chatgpt.com/codex".to_string());
        assert!(provider.is_codex_official());

        provider.website_url = None;
        provider.name = "OpenAI Official".to_string();
        assert!(provider.is_codex_official());
    }
}

#[cfg(test)]
mod issue_71_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn meta_with_both_common_config_keys_causes_duplicate_field_error() {
        // When both commonConfigEnabled (rename) and applyCommonConfig (alias)
        // are present, serde rejects as duplicate field.
        let meta_json = json!({
            "commonConfigEnabled": true,
            "applyCommonConfig": false
        });

        let result: Result<ProviderMeta, _> = serde_json::from_value(meta_json);
        assert!(
            result.is_err(),
            "serde should reject duplicate rename+alias keys"
        );
        assert!(
            result.unwrap_err().to_string().contains("duplicate field"),
            "error should mention duplicate field"
        );
    }

    #[test]
    fn meta_with_only_alias_key_deserializes_ok() {
        // After the fix, to_provider_json_value removes commonConfigEnabled
        // before inserting applyCommonConfig, so only one key remains.
        let meta_json = json!({
            "applyCommonConfig": false
        });

        let result: ProviderMeta =
            serde_json::from_value(meta_json).expect("should deserialize with alias only");
        assert_eq!(result.apply_common_config, Some(false));
    }

    #[test]
    fn provider_with_only_alias_in_meta_deserializes_ok() {
        let provider_json = json!({
            "id": "test",
            "name": "Test",
            "settingsConfig": {},
            "meta": {
                "applyCommonConfig": true
            }
        });
        let provider: Provider =
            serde_json::from_value(provider_json).expect("should deserialize provider");
        assert_eq!(provider.meta.unwrap().apply_common_config, Some(true));
    }

    #[test]
    fn provider_roundtrip_preserves_upstream_meta_fields_for_auth_and_type() {
        let provider_json = json!({
            "id": "test",
            "name": "Test",
            "settingsConfig": {},
            "meta": {
                "authBinding": {
                    "source": "managed_account",
                    "authProvider": "github_copilot",
                    "accountId": "acc-1"
                },
                "apiKeyField": "ANTHROPIC_AUTH_TOKEN",
                "providerType": "github_copilot",
                "codexFastMode": true,
                "githubAccountId": "gh-123"
            }
        });

        let provider: Provider =
            serde_json::from_value(provider_json).expect("provider should deserialize");
        let serialized = serde_json::to_value(&provider).expect("provider should serialize");
        let meta = serialized
            .get("meta")
            .and_then(|value| value.as_object())
            .expect("meta should exist after roundtrip");

        assert_eq!(
            meta.get("authBinding")
                .and_then(|value| value.get("source"))
                .and_then(|value| value.as_str()),
            Some("managed_account")
        );
        assert_eq!(
            meta.get("authBinding")
                .and_then(|value| value.get("authProvider"))
                .and_then(|value| value.as_str()),
            Some("github_copilot")
        );
        assert_eq!(
            meta.get("authBinding")
                .and_then(|value| value.get("accountId"))
                .and_then(|value| value.as_str()),
            Some("acc-1")
        );
        assert_eq!(
            meta.get("apiKeyField").and_then(|value| value.as_str()),
            Some("ANTHROPIC_AUTH_TOKEN")
        );
        assert_eq!(
            meta.get("providerType").and_then(|value| value.as_str()),
            Some("github_copilot")
        );
        assert_eq!(
            meta.get("codexFastMode").and_then(|value| value.as_bool()),
            Some(true)
        );
        assert_eq!(
            meta.get("githubAccountId").and_then(|value| value.as_str()),
            Some("gh-123")
        );
    }

    #[test]
    fn official_subscription_tool_matches_desktop_provider_rules() {
        let claude_oauth =
            Provider::with_id("claude".into(), "Claude".into(), json!({"env": {}}), None);
        assert_eq!(
            claude_oauth.official_subscription_tool(&AppType::Claude),
            Some("claude")
        );

        let claude_custom = Provider::with_id(
            "claude-custom".into(),
            "Claude Custom".into(),
            json!({"env": {"ANTHROPIC_BASE_URL": "https://api.example.com"}}),
            None,
        );
        assert_eq!(
            claude_custom.official_subscription_tool(&AppType::Claude),
            None
        );

        let codex_oauth = Provider::with_id(
            "codex".into(),
            "Codex".into(),
            json!({
                "auth": {},
                "config": "base_url = \"https://api.example.com/v1\""
            }),
            None,
        );
        assert_eq!(
            codex_oauth.official_subscription_tool(&AppType::Codex),
            Some("codex")
        );

        let codex_api_key = Provider::with_id(
            "codex-key".into(),
            "Codex Key".into(),
            json!({"auth": {"OPENAI_API_KEY": "sk-custom"}}),
            None,
        );
        assert_eq!(
            codex_api_key.official_subscription_tool(&AppType::Codex),
            None
        );

        let codex_bearer = Provider::with_id(
            "codex-bearer".into(),
            "Codex Bearer".into(),
            json!({"config": "experimental_bearer_token = \"sk-custom\""}),
            None,
        );
        assert_eq!(
            codex_bearer.official_subscription_tool(&AppType::Codex),
            None
        );

        let gemini_oauth =
            Provider::with_id("gemini".into(), "Gemini".into(), json!({"env": {}}), None);
        assert_eq!(
            gemini_oauth.official_subscription_tool(&AppType::Gemini),
            Some("gemini")
        );

        let gemini_custom = Provider::with_id(
            "gemini-custom".into(),
            "Gemini Custom".into(),
            json!({"env": {"GOOGLE_GEMINI_BASE_URL": "https://api.example.com"}}),
            None,
        );
        assert_eq!(
            gemini_custom.official_subscription_tool(&AppType::Gemini),
            None
        );
        assert_eq!(
            gemini_oauth.official_subscription_tool(&AppType::OpenCode),
            None
        );
    }
}
