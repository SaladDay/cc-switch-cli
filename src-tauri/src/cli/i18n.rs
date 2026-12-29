#![expect(
    clippy::if_same_then_else,
    reason = "generated i18n accessors may share text across locales"
)]

use crate::settings::{get_settings, update_settings, AppSettings};
use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(test)]
use std::cell::RefCell;

/// Supported languages
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    English,
    Chinese,
}

impl Language {
    pub fn code(&self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Chinese => "zh",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Chinese => "中文",
        }
    }

    pub fn from_code(code: &str) -> Self {
        match code.to_lowercase().as_str() {
            "zh" | "zh-cn" | "zh-tw" | "chinese" => Language::Chinese,
            _ => Language::English,
        }
    }
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.display_name())
    }
}

const LANG_UNINITIALIZED: u8 = 0;
const LANG_ENGLISH: u8 = 1;
const LANG_CHINESE: u8 = 2;

static LANGUAGE_STATE: AtomicU8 = AtomicU8::new(LANG_UNINITIALIZED);

#[inline]
fn encode_language(lang: Language) -> u8 {
    match lang {
        Language::English => LANG_ENGLISH,
        Language::Chinese => LANG_CHINESE,
    }
}

fn init_language_state() -> Language {
    let lang = if cfg!(test) {
        // Keep unit tests deterministic and avoid reading real user settings.
        Language::English
    } else {
        // Read the persisted settings directly while initializing the language
        // store. Localized validation errors can be constructed while the
        // in-memory settings store is write-locked, so re-entering
        // `get_settings()` here would deadlock on first use.
        let settings = AppSettings::load();
        settings
            .language
            .as_deref()
            .map(Language::from_code)
            .unwrap_or(Language::English)
    };
    let encoded = encode_language(lang);
    let _ = LANGUAGE_STATE.compare_exchange(
        LANG_UNINITIALIZED,
        encoded,
        Ordering::Release,
        Ordering::Acquire,
    );
    match LANGUAGE_STATE.load(Ordering::Acquire) {
        LANG_CHINESE => Language::Chinese,
        _ => Language::English,
    }
}

#[cfg(test)]
thread_local! {
    static TEST_LANGUAGE_OVERRIDE: RefCell<Option<Language>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestLanguageGuard(Option<Language>);

#[cfg(test)]
impl Drop for TestLanguageGuard {
    fn drop(&mut self) {
        TEST_LANGUAGE_OVERRIDE.with(|slot| {
            *slot.borrow_mut() = self.0;
        });
    }
}

#[cfg(test)]
pub(crate) fn use_test_language(lang: Language) -> TestLanguageGuard {
    let previous = TEST_LANGUAGE_OVERRIDE.with(|slot| slot.replace(Some(lang)));
    TestLanguageGuard(previous)
}

/// Get current language
#[inline]
pub fn current_language() -> Language {
    #[cfg(test)]
    if let Some(lang) = TEST_LANGUAGE_OVERRIDE.with(|slot| *slot.borrow()) {
        return lang;
    }

    match LANGUAGE_STATE.load(Ordering::Relaxed) {
        LANG_ENGLISH => Language::English,
        LANG_CHINESE => Language::Chinese,
        _ => init_language_state(),
    }
}

/// Set current language and persist
pub fn set_language(lang: Language) -> Result<(), crate::error::AppError> {
    LANGUAGE_STATE.store(encode_language(lang), Ordering::Release);

    // Persist to settings
    let mut settings = get_settings();
    settings.language = Some(lang.code().to_string());
    update_settings(settings)
}

/// Check if current language is Chinese
pub fn is_chinese() -> bool {
    current_language() == Language::Chinese
}

// ============================================================================
// Localized Text Macros and Functions
// ============================================================================

/// Get localized text based on current language
#[macro_export]
macro_rules! t {
    ($en:expr, $zh:expr) => {
        if $crate::i18n::is_chinese() {
            $zh
        } else {
            $en
        }
    };
}

// Re-export for convenience
pub use t;

// ============================================================================
// Common UI Texts
// ============================================================================

pub mod texts {
    use super::is_chinese;
    macro_rules! i18n_str {
        ($($name:ident => ($zh:expr, $en:expr);)*) => {
            $(pub fn $name() -> &'static str {
                if is_chinese() {
                    $zh
                } else {
                    $en
                }
            })*
        };
    }

    macro_rules! i18n_const {
        ($($name:ident => $val:expr;)*) => {
            $(pub fn $name() -> &'static str {
                $val
            })*
        };
    }

    macro_rules! i18n_fmt {
        ($($name:ident($($arg:ident : $ty:ty),* $(,)?) => [$($zh:tt)+] | [$($en:tt)+];)*) => {
            $(pub fn $name($($arg: $ty),*) -> String {
                if is_chinese() {
                    format!($($zh)+)
                } else {
                    format!($($en)+)
                }
            })*
        };
    }

    i18n_const! {
        welcome_title => "CC-Switch";
        tui_app_title => "cc-switch";
        tui_filter_icon => "🔎 ";
        tui_marker_active => "✓";
        tui_marker_inactive => " ";
        tui_highlight_symbol => "➤ ";
        tui_toast_prefix_info => " ℹ ";
        tui_toast_prefix_success => " ✓ ";
        tui_toast_prefix_warning => " ! ";
        tui_toast_prefix_error => " ✗ ";
        tui_icon_app => "📱";
        tui_default_config_filename => "config.json";
        tui_default_config_export_path => "./config-export.sql";
        tui_default_common_snippet => "{}\n";
        tui_editor_json_field_title => "JSON";
        tui_editor_toml_field_title => "TOML";
        tui_na => "N/A";
        tui_quota_tier_premium => "premium";
        tui_quota_tier_gemini_pro => "Gemini Pro";
        tui_quota_tier_gemini_flash => "Gemini Flash";
        tui_quota_tier_gemini_flash_lite => "Gemini Flash Lite";
        tui_header_id => "ID";
        tui_header_api_url => "API URL";
        tui_header_claude_short => "C";
        tui_header_codex_short => "X";
        tui_header_gemini_short => "G";
        tui_header_opencode_short => "O";
        tui_label_id => "ID";
        tui_label_api_url => "API URL";
        tui_label_url => "URL";
        tui_label_headers => "Headers";
        tui_form_json_title => "JSON";
        tui_settings_openclaw_config_dir_default_value => "Default (~/.openclaw)";
        tui_settings_pi_config_dir_default_value => "Default (~/.pi/agent)";
        tui_settings_agy_config_dir_default_value => "Default (~/.gemini)";
        tui_skills_source_marketplace => "skills.sh";
        tui_config_s3_title => "S3 Compatible";
        tui_s3_region => "Region";
        tui_s3_bucket => "Bucket";
        tui_s3_access_key_id => "Access Key ID";
        tui_s3_secret_access_key => "Secret Access Key";
        tui_s3_endpoint => "Endpoint";
        tui_s3_profile => "Profile";
        tui_s3_preset_aws => "AWS S3";
        tui_s3_preset_minio => "MinIO";
        tui_s3_preset_r2 => "Cloudflare R2";
        tui_webdav_base_url => "Base URL";
        tui_mcp_headers_title => "MCP Headers";
        provider_name_placeholder => "OpenAI";
        website_url_placeholder => "https://openai.com";
        no_providers_hint => "Use 'cc-switch provider add' to create a new provider.";
        cannot_delete_current_provider => "Cannot delete the current active provider. Please switch to another provider first.";
        claude_auth_field_api_key => "ANTHROPIC_API_KEY";
        summary_divider => "======================";
        tui_label_mcp_short => "MCP:";
    }

    i18n_str! {
        entity_provider => ("供应商", "provider");
        entity_server => ("服务器", "server");
        entity_prompt => ("提示词", "prompt");
        application => ("应用程序", "Application");
        goodbye => ("👋 再见！", "👋 Goodbye!");
        interactive_requires_tty => ("交互模式需要在 TTY 终端中运行（请不要通过管道/重定向调用）。", "Interactive mode requires a TTY (do not run with pipes/redirection).");
        interactive_legacy_tui_removed => ("旧版 legacy TUI 已移除，请直接使用当前默认的交互 TUI。", "The legacy TUI has been removed. Please use the default interactive TUI instead.");
        tui_tabs_title => ("App", "App");
        tui_hint_app_switch => ("切换 App:", "Switch App:");
        tui_toast_clipboard_request_sent => ("复制请求已发送到终端。", "Clipboard request sent to the terminal.");
        tui_toast_copied_to_clipboard => ("已复制到剪贴板。", "Copied to clipboard.");
        tui_toast_copy_to_clipboard_failed => ("无法复制到剪贴板，请重试。", "Could not copy to the clipboard. Please try again.");
        tui_toast_json_must_be_object => ("JSON 必须是对象（例如：{\"env\":{...}}）", "JSON must be an object (e.g. {\"env\":{...}})");
        tui_nav_title => ("菜单", "Menu");
        tui_filter_title => ("过滤", "Filter");
        tui_session_message_page_filter_title => ("过滤 · 当前消息页", "Filter · Current message page");
        tui_footer_global => ("[ ] 切换应用  ←→ 切换菜单/内容  ↑↓ 移动  Enter 详情  Space 切换  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  ←→ focus menu/content  ↑↓ move  Enter details  Space switch  / filter  Esc back  ? help");
        tui_footer_group_nav => ("导航", "NAV");
        tui_footer_group_actions => ("功能", "ACT");
        tui_footer_nav_keys => ("←→ 菜单/内容  ↑↓ 移动", "←→ menu/content  ↑↓ move");
        tui_footer_action_keys => ("[ ] 切换应用  Enter 详情  Space 切换  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  Enter details  Space switch  / filter  Esc back  ? help");
        tui_footer_action_keys_main => ("[ ] 切换应用  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  / filter  Esc back  ? help");
        tui_footer_action_keys_providers => ("[ ] 切换应用  Space 切换  a 新增  e 编辑  d 删除  t 测试  r 刷新  o 临时启动  f 管理故障转移  x 设为默认  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  Space switch  a add  e edit  d delete  t test  r refresh  o launch temp  f manage failover  x set default  / filter  Esc back  ? help");
        tui_footer_action_keys_mcp => ("[ ] 切换应用  x 启用/禁用  m 应用  a 添加  e 编辑  i 导入  d 删除  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  x toggle  m apps  a add  e edit  i import  d delete  / filter  Esc back  ? help");
        tui_footer_action_keys_prompts => ("[ ] 切换应用  Space 启用/禁用  a 新增  Enter 查看  e 编辑  d 删除  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  Space toggle  a add  Enter view  e edit  d delete  / filter  Esc back  ? help");
        tui_footer_action_keys_config => ("[ ] 切换应用  Enter 打开  e 编辑片段  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  Enter open  e edit snippet  / filter  Esc back  ? help");
        tui_footer_action_keys_common_snippet_view => ("a 应用  c 清空  e 编辑  ↑↓ 滚动  Esc 返回", "a apply  c clear  e edit  ↑↓ scroll  Esc back");
        tui_footer_action_keys_settings => ("[ ] 切换应用  Enter 应用  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  Enter apply  / filter  Esc back  ? help");
        tui_footer_action_keys_global => ("[ ] 切换应用  / 过滤  Esc 返回  ? 帮助", "[ ] switch app  / filter  Esc back  ? help");
        tui_footer_filter_mode => ("输入关键字过滤，Enter 应用，Esc 清空并退出", "Type to filter, Enter apply, Esc clear & exit");
        tui_help_title => ("帮助", "Help");
        tui_confirm_title => ("确认", "Confirm");
        tui_confirm_exit_title => ("退出", "Exit");
        tui_confirm_exit_message => ("确定退出 cc-switch？", "Exit cc-switch?");
        tui_confirm_yes_hint => ("y/Enter = 是", "y/Enter = Yes");
        tui_confirm_no_hint => ("n/Esc   = 否", "n/Esc   = No");
        tui_input_title => ("输入", "Input");
        tui_editor_text_field_title => ("文本", "Text");
        tui_editor_hint_view => ("Enter 编辑  ↑↓ 滚动  Ctrl+S 保存  Esc 返回", "Enter edit  ↑↓ scroll  Ctrl+S save  Esc back");
        tui_editor_hint_edit => ("编辑中：Esc 退出编辑  Ctrl+S 保存", "Editing: Esc stop editing  Ctrl+S save");
        tui_editor_discard_title => ("放弃修改", "Discard Changes");
        tui_editor_discard_message => ("有未保存的修改，确定放弃？", "You have unsaved changes. Discard them?");
        tui_editor_save_before_close_title => ("当前未保存", "Unsaved Changes");
        tui_editor_save_before_close_message => ("当前有未保存的修改。", "You have unsaved changes.");
        tui_speedtest_title => ("测速", "Speedtest");
        tui_stream_check_title => ("健康检查", "Stream Check");
        tui_provider_test_menu_title => ("测试", "Test");
        tui_header_config_error => ("配置错误", "Config Error");
        tui_home_section_connection => ("连接信息", "Connection Details");
        tui_home_section_proxy => ("代理仪表盘", "Proxy Dashboard");
        tui_home_section_context => ("Session Context", "Session Context");
        tui_home_section_local_env_check => ("本地环境检查", "Local environment check");
        tui_home_section_webdav => ("WebDAV 同步", "WebDAV Sync");
        tui_home_chart_card_range => ("近 30 天", "30d");
        tui_home_chart_other => ("其他", "Other");
        tui_home_chart_live => ("实时", "live");
        tui_home_chart_never_synced => ("尚未导入本地用量", "no local import yet");
        tui_home_chart_just_now => ("刚刚", "just now");
        tui_home_chart_empty_pending => ("暂无用量：等待首次同步", "No usage yet - first sync pending");
        tui_label_webdav_status => ("状态", "Status");
        tui_label_webdav_last_sync => ("最近同步", "Last sync");
        tui_webdav_status_not_configured => ("未配置", "Not configured");
        tui_webdav_status_configured => ("已配置", "Configured");
        tui_webdav_status_never_synced => ("从未同步", "Never synced");
        tui_webdav_status_ok => ("正常", "OK");
        tui_webdav_status_error => ("失败", "Error");
        tui_local_env_not_installed => ("未安装或不可执行", "not installed or not executable");
        tui_local_env_checking => ("正在检查版本…", "checking version…");
        tui_local_env_version_unavailable => ("已安装 · 版本暂不可用", "installed · version unavailable");
        tui_local_env_check_unavailable => ("检查暂不可用", "check unavailable");
        tui_home_status_online => ("在线", "Online");
        tui_home_status_offline => ("离线", "Offline");
        tui_proxy_dashboard_status_running => ("已启用", "ACTIVE");
        tui_proxy_dashboard_status_stopped => ("本地", "LOCAL");
        tui_proxy_dashboard_status_local_only => ("仅本地", "LOCAL ONLY");
        tui_proxy_dashboard_status_unsupported => ("不支持", "UNSUPPORTED");
        tui_proxy_dashboard_failover_copy => ("仅做手动路由，不会自动切换供应商。", "automatic failover stays off; provider changes stay manual.");
        tui_proxy_loading_title_start => ("启动代理中", "Starting proxy");
        tui_proxy_loading_title_stop => ("停止代理中", "Stopping proxy");
        tui_proxy_dashboard_running_elsewhere => ("代理已在运行。请先停止当前路由，再从这里启动。", "Proxy is already running. Stop the current route before starting it here.");
        tui_proxy_dashboard_shared_runtime_ready => ("共享 runtime 就绪", "Shared runtime ready");
        tui_proxy_dashboard_takeover_active => ("已接管", "active");
        tui_proxy_dashboard_takeover_inactive => ("未接管", "inactive");
        tui_proxy_dashboard_takeover_unsupported => ("不支持", "not supported");
        tui_proxy_dashboard_uptime_stopped => ("未运行", "--");
        tui_proxy_dashboard_requests_idle => ("暂无流量", "No traffic yet");
        tui_proxy_dashboard_tokens_idle => ("暂无 token 流量", "No token traffic yet");
        tui_proxy_dashboard_target_waiting => ("等待首个请求", "Waiting for first request");
        tui_label_current_app_takeover => ("当前应用接管", "Current app takeover");
        tui_label_current_app_route => ("当前应用路由", "Current app route");
        tui_label_latest_proxy_route => ("最近代理路由", "Latest proxy route");
        tui_label_shared_runtime => ("共享 runtime", "Shared runtime");
        tui_label_listen => ("监听", "Listen");
        tui_label_uptime => ("运行时长", "Uptime");
        tui_label_requests => ("请求", "Requests");
        tui_label_traffic => ("流量", "Traffic");
        tui_label_proxy_requests => ("代理总请求", "Proxy requests");
        tui_label_active_target => ("当前路由目标", "Active target");
        tui_label_last_error => ("最近错误", "Last error");
        tui_label_last_proxy_error => ("最近一次代理错误", "Last proxy error");
        tui_label_mcp_servers_active => ("已启用", "Active");
        tui_loading => ("处理中…", "Working…");
        tui_header_quota => ("额度", "Quota");
        tui_label_quota => ("额度", "Quota");
        tui_label_provider_proxy => ("代理", "Proxy");
        tui_provider_needs_proxy_label => ("需要代理", "Needs Proxy");
        tui_provider_no_proxy_support_label => ("不支持代理", "No Proxy Support");
        tui_quota_loading => ("查询中…", "checking…");
        tui_quota_not_available => ("不可用", "not available");
        tui_quota_parse_error => ("凭据解析失败", "credential parse failed");
        tui_quota_expired => ("登录过期", "login expired");
        tui_quota_query_failed => ("查询失败", "query failed");
        tui_quota_not_queried => ("未查询", "not queried");
        tui_quota_refresh_hint => ("按 r 刷新", "press r to refresh");
        tui_quota_ok => ("已获取", "ok");
        tui_quota_last_checked => ("更新于", "checked");
        tui_quota_just_now => ("刚刚", "just now");
        tui_quota_extra_usage => ("额外用量", "Extra usage");
        tui_quota_tier_five_hour => ("5小时", "5h");
        tui_quota_tier_seven_day => ("7天", "7d");
        tui_quota_tier_seven_day_opus => ("7天 Opus", "7d Opus");
        tui_quota_tier_seven_day_sonnet => ("7天 Sonnet", "7d Sonnet");
        tui_quota_tier_weekly_limit => ("周额度", "weekly");
        tui_header_directory => ("目录", "Directory");
        tui_header_repo => ("仓库", "Repo");
        tui_header_branch => ("分支", "Branch");
        tui_header_path => ("路径", "Path");
        tui_header_found_in => ("发现于", "Found In");
        tui_header_field => ("字段", "Field");
        tui_header_value => ("值", "Value");
        tui_label_directory => ("目录", "Directory");
        tui_label_enabled_for => ("已启用", "Enabled");
        tui_label_repo => ("仓库", "Repo");
        tui_label_readme => ("README", "README");
        tui_label_base_url => ("API 请求地址", "Base URL");
        tui_label_api_key => ("API Key", "API Key");
        tui_label_local_proxy_settings => ("本地代理设置", "Local Proxy Settings");
        tui_label_custom_user_agent => ("自定义 User-Agent", "Custom User-Agent");
        tui_user_agent_picker_title => ("选择 User-Agent", "Select User-Agent");
        tui_user_agent_custom_option => ("自定义…", "Custom...");
        tui_user_agent_no_override_option => ("不覆盖", "Do not override");
        tui_user_agent_presets_heading => ("预设", "Presets");
        tui_user_agent_invalid_hint => ("User-Agent 不能包含控制字符（如换行符）", "User-Agent must not contain control characters (e.g. line breaks)");
        tui_label_local_proxy_header_overrides => ("Header 覆盖", "Header Overrides");
        tui_label_local_proxy_body_overrides => ("Body 覆盖", "Body Overrides");
        tui_local_proxy_headers_editor_title => ("编辑 Header 覆盖", "Edit Header Overrides");
        tui_local_proxy_body_editor_title => ("编辑 Body 覆盖", "Edit Body Overrides");
        tui_override_json_not_object => ("JSON 必须是对象", "JSON must be an object");
        tui_override_header_empty_name => ("Header 名称不能为空", "Header name must not be empty");
        tui_override_body_stream_protected => ("Body 覆盖不能包含协议字段 \"stream\"", "Body override must not include protocol field \"stream\"");
        tui_label_claude_api_format => ("API 格式", "API Format");
        tui_label_codex_anthropic_auth_field => ("认证字段", "Auth field");
        tui_label_codex_impersonate_claude_code => ("模拟 Claude Code 客户端", "Emulate Claude Code client");
        tui_label_codex_max_output_tokens => ("最大输出 tokens", "Max output tokens");
        tui_codex_max_output_tokens_invalid => ("最大输出 tokens 必须留空或填写大于 0 的整数", "Max output tokens must be empty or an integer greater than 0");
        tui_claude_api_format_requires_proxy_title => ("需开启代理", "Proxy Required");
        tui_full_url_requires_proxy_message => ("已开启完整 URL 模式\n必须通过本地代理使用，否则客户端会继续拼接请求路径\n请在主页按 P 开启本地代理", "Full URL mode is enabled.\nThis mode requires the local proxy; otherwise the client will still append its request path.\nPress P on the home page to open local proxy.");
        tui_label_codex_local_routing => ("本地路由", "Local Routing");
        tui_label_codex_upstream_format => ("上游格式", "Upstream format");
        tui_label_codex_prompt_cache_routing => ("提示词缓存路由", "Prompt cache routing");
        tui_label_codex_model_mapping => ("模型映射", "Model mapping");
        tui_codex_local_routing_enable => ("需要本地路由映射", "Needs local routing mapping");
        tui_toggle_on => ("打开", "On");
        tui_toggle_off => ("关闭", "Off");
        tui_codex_reasoning_supports_thinking => ("支持思考模式", "Supports Thinking");
        tui_codex_reasoning_supports_effort => ("支持思考等级", "Supports Reasoning Effort");
        tui_codex_model_catalog => ("模型映射", "Model Mapping");
        tui_codex_model_catalog_model_header => ("模型", "Model");
        tui_codex_model_catalog_display_header => ("显示名称", "Display");
        tui_codex_model_catalog_context_header => ("上下文", "Context");
        tui_codex_model_catalog_empty => ("暂无模型映射", "No model mappings");
        tui_codex_reasoning_levels_header => ("档位", "Levels");
        tui_codex_reasoning_levels => ("推理档位", "Reasoning Levels");
        tui_codex_default_reasoning_header => ("默认", "Default");
        tui_codex_default_reasoning_level => ("默认推理档位", "Default Reasoning Level");
        tui_codex_reasoning_auto => ("自动", "Auto");
        tui_codex_model_catalog_model_prompt => ("模型 ID", "Model ID");
        tui_codex_model_catalog_display_prompt => ("显示名称", "Display Name");
        tui_codex_model_catalog_context_prompt => ("上下文窗口", "Context Window");
        tui_codex_model_catalog_preview_title => ("模型映射", "Model Mapping");
        tui_claude_api_format_popup_title => ("API 格式", "API Format");
        tui_label_claude_model_config => ("模型映射", "Model Mapping");
        tui_label_claude_fallback_model => ("默认兜底模型", "Default fallback model");
        tui_label_claude_fallback_one_m => ("默认模型 1M", "Default model 1M");
        tui_label_claude_quick_config => ("快捷配置菜单", "Quick Config Menu");
        tui_label_codex_quick_config => ("快捷配置菜单", "Quick Config Menu");
        tui_label_codex_goal_mode => ("启用 Goal mode", "Enable Goal mode");
        tui_label_codex_remote_compaction => ("启用远程压缩", "Enable remote compaction");
        tui_label_claude_hide_attribution => ("隐藏 AI 署名", "Hide AI Attribution");
        tui_label_claude_teammates => ("Teammates 模式", "Teammates Mode");
        tui_label_claude_tool_search => ("启用 Tool Search", "Enable Tool Search");
        tui_label_claude_effort_max => ("最大强度思考", "Max Effort Thinking");
        tui_label_claude_disable_auto_upgrade => ("禁用自动升级", "Disable Auto-Upgrade");
        tui_label_chatgpt_account => ("ChatGPT 账号", "ChatGPT Account");
        tui_label_codex_fast_mode => ("FAST 模式", "FAST mode");
        tui_full_url_label => ("完整 URL", "Full URL");
        tui_label_provider_package => ("Provider / npm 包", "Provider / npm");
        tui_label_openclaw_api => ("API 协议", "API Mode");
        tui_label_openclaw_user_agent => ("发送 User-Agent", "Send User-Agent");
        tui_label_openclaw_models => ("模型列表", "Models");
        tui_label_hermes_api_mode => ("API 模式", "API Mode");
        tui_label_hermes_provider_key => ("供应商标识", "Provider Key");
        tui_label_hermes_base_url => ("API 端点", "API Endpoint");
        tui_label_hermes_models => ("模型列表", "Models");
        tui_label_hermes_rate_limit_delay => ("请求间隔（秒）", "Rate limit delay (seconds)");
        tui_hint_hermes_rate_limit_delay => ("连续请求间的最小间隔秒数（可选）。留空表示无限制。", "Minimum delay in seconds between consecutive requests (optional). Leave empty for no limit.");
        tui_hermes_rate_limit_delay_invalid => ("请求间隔必须是大于等于 0 的数字", "Rate limit delay must be a number greater than or equal to 0");
        tui_hermes_provider_key_invalid => ("供应商标识只能包含小写字母、数字和连字符", "Provider key can only contain lowercase letters, numbers, and hyphens");
        tui_hermes_base_url_required => ("API 端点不能为空", "API endpoint is required");
        tui_hermes_base_url_scheme => ("请使用 http:// 或 https:// 开头的地址", "Use an http:// or https:// address");
        tui_hermes_base_url_invalid => ("API 端点不是有效的 URL", "API endpoint is not a valid URL");
        tui_label_openclaw_status => ("状态", "Status");
        tui_opencode_config_status_label => ("OpenCode 配置", "OpenCode Config");
        tui_label_provider_config_status => ("配置状态", "Config Status");
        tui_provider_status_in_config => ("已添加到配置", "in config");
        tui_provider_status_saved_only => ("仅已保存", "saved only");
        tui_provider_status_untracked => ("未跟踪", "untracked");
        tui_label_openclaw_model => ("模型", "Model");
        tui_openclaw_status_default => ("默认", "default");
        tui_provider_status_in_use => ("已在用", "in use");
        tui_openclaw_status_in_config_and_saved => ("配置中 + 已保存", "in config + saved");
        tui_openclaw_status_live_only => ("仅当前配置", "live only");
        tui_openclaw_status_saved_only => ("仅已保存", "saved only");
        tui_openclaw_status_untracked => ("未跟踪", "untracked");
        tui_openclaw_models_open_hint => ("按 Enter 编辑 OpenClaw 模型列表", "Press Enter to edit OpenClaw models");
        tui_openclaw_models_editor_title => ("OpenClaw 模型列表", "OpenClaw Models");
        tui_hermes_models_open_hint => ("Enter 编辑模型列表", "Enter to edit models");
        tui_hermes_models_no_models => ("暂无模型配置。切换到此供应商时将不会更新默认模型。", "No models configured. Switching to this provider won't change the default model.");
        tui_hermes_models_hint => ("切换到此供应商时，第一个模型会写入顶层 model.default。", "On switch, the first model is written to top-level model.default.");
        tui_hermes_models_fetch_hint => ("获取模型列表后，可在当前模型 ID 行选择模型", "Fetch models, then select a model for the current model ID row");
        tui_hermes_models_add_hint => ("添加一个空模型行", "Add an empty model row");
        tui_model_fetch_need_config => ("请先填写 API 端点和 API Key", "Please fill in API endpoint and API Key first");
        tui_model_fetch_need_api_key => ("请先填写 API Key", "Please fill in API Key first");
        tui_model_fetch_need_endpoint => ("请先填写 API 端点", "Please fill in API endpoint first");
        tui_hermes_memory_title => ("Hermes 记忆管理", "Hermes Memory");
        tui_hermes_memory_agent_tab => ("Agent 记忆", "Agent Memory");
        tui_hermes_memory_user_tab => ("用户记忆", "User Memory");
        tui_hermes_memory_directory_label => ("记忆目录", "Memory directory");
        tui_hermes_memory_file_label => ("文件", "File");
        tui_hermes_memory_status_label => ("状态", "Status");
        tui_hermes_memory_usage_label => ("用量", "Usage");
        tui_hermes_memory_preview_label => ("预览", "Preview");
        tui_toast_json_must_be_array => ("JSON 必须是数组", "JSON must be an array");
        tui_toast_json_must_be_object_or_array => ("JSON 必须是对象或数组", "JSON must be an object or array");
        tui_label_opencode_model_id => ("主模型 ID", "Main Model ID");
        tui_label_opencode_model_name => ("主模型名称", "Main Model Name");
        tui_label_context_limit => ("上下文限制", "Context Limit");
        tui_label_output_limit => ("输出限制", "Output Limit");
        tui_label_command => ("命令", "Command");
        tui_label_mcp_type => ("连接类型", "Transport");
        tui_label_args => ("参数", "Args");
        tui_label_env => ("环境变量", "Env");
        tui_mcp_args_invalid => ("参数格式无效，请检查引号或转义符", "Invalid argument syntax; check quotes and escapes");
        tui_preview_omitted_too_large => ("[预览已省略：配置过大]", "[preview omitted: configuration too large]");
        tui_mcp_env_editor_hint => ("按 Enter 管理环境变量", "Press Enter to manage env entries");
        tui_mcp_type_editor_hint => ("按 Enter 选择连接类型", "Press Enter to choose transport");
        tui_mcp_key_label => ("键", "Key");
        tui_mcp_value_label => ("值", "Value");
        tui_label_app_claude => ("应用: Claude", "App: Claude");
        tui_label_app_codex => ("应用: Codex", "App: Codex");
        tui_label_app_gemini => ("应用: Gemini", "App: Gemini");
        tui_label_app_opencode => ("应用: OpenCode", "App: OpenCode");
        tui_label_app_hermes => ("应用: Hermes", "App: Hermes");
        tui_label_app_agy => ("应用: Antigravity", "App: Antigravity");
        tui_form_templates_title => ("模板", "Templates");
        tui_provider_template_picker_title => ("供应商模板", "Provider templates");
        tui_provider_template_section_builtin => ("内置", "Built-in");
        tui_provider_template_section_sponsors => ("赞助商", "Sponsors");
        tui_form_common_config_button => ("通用配置", "Common Config");
        tui_form_attach_common_config => ("添加通用配置", "Attach Common Config");
        tui_form_fields_title => ("字段", "Fields");
        tui_usage_query_configure_title => ("配置用量查询", "Configure Usage Query");
        tui_usage_query_notice_message => ("用量查询需要配置专用的查询脚本或 API 参数，请确保您已从供应商处获取相关信息。\n\n如不确定如何配置，请先查阅供应商文档。", "Usage query requires a custom script or API parameters. Please make sure you have obtained the necessary information from your provider.\n\nIf unsure how to configure, please consult your provider's documentation first.");
        tui_usage_query_enable => ("启用用量查询", "Enable usage query");
        tui_usage_query_template => ("预设模板", "Preset template");
        tui_usage_query_access_token => ("访问令牌（在个人安全设置里获取）", "Access Token");
        tui_usage_query_user_id => ("用户 ID", "User ID");
        tui_usage_query_timeout_seconds => ("超时时间（秒）", "Timeout (seconds)");
        tui_usage_query_auto_interval => ("自动查询间隔（分钟，0 表示不自动查询）", "Auto query interval (minutes, 0 to disable)");
        tui_usage_query_script => ("提取器代码", "Extractor Code");
        tui_usage_query_script_preview_title => ("提取器代码 | 返回对象需包含剩余额度等字段", "Extractor code | Return object should include remaining quota fields");
        tui_usage_query_script_help_title => ("脚本编写说明：", "Script writing instructions:");
        tui_usage_query_copilot_auto_auth => ("自动使用 OAuth 认证，无需手动配置凭证", "Auto OAuth authentication, no manual credentials needed");
        tui_usage_query_token_plan_hint => ("自动使用供应商的 API Key 和 Base URL 查询 Token Plan 额度", "Automatically uses the provider's API Key and Base URL to query Token Plan quota");
        tui_usage_query_balance_hint => ("自动使用供应商的 API Key 查询账户余额", "Automatically uses the provider's API Key to query account balance");
        tui_usage_query_official_subscription_hint => ("读取本机 CLI 的 OAuth 凭据，并调用官方接口查询订阅额度。默认关闭，只有启用后才会请求。", "Reads the local CLI OAuth credentials and calls the official API to query subscription quota. Disabled by default and only requests after you enable it.");
        tui_usage_query_script_empty => ("脚本配置不能为空", "Script configuration cannot be empty");
        tui_usage_query_must_have_return => ("脚本必须包含 return 语句", "Script must contain return statement");
        tui_usage_query_coding_plan_provider => ("Coding Plan 供应商", "Coding Plan Provider");
        tui_usage_query_info => ("说明", "Info");
        tui_usage_query_custom_hint => ("支持变量: {{apiKey}}, {{baseUrl}} | extractor 函数接收 API 响应的 JSON 对象", "Supported variables: {{apiKey}}, {{baseUrl}} | extractor function receives API response JSON object");
        tui_usage_query_credentials_config => ("凭证配置", "Credentials");
        tui_usage_query_credentials_hint => ("留空则自动使用供应商配置", "Leave empty to use provider config");
        tui_usage_query_optional => ("可选", "optional");
        tui_usage_query_base_url => ("请求地址", "Base URL");
        tui_usage_query_api_key_placeholder => ("留空则使用供应商的 API Key", "Leave empty to use provider's API Key");
        tui_usage_query_base_url_placeholder => ("留空则使用供应商的请求地址", "Leave empty to use provider's base URL");
        tui_usage_query_access_token_placeholder => ("在'安全设置'里生成", "Generate in 'Security Settings'");
        tui_usage_query_user_id_placeholder => ("例如：114514", "e.g., 114514");
        tui_usage_query_config_format => ("配置格式：", "Configuration format:");
        tui_usage_query_extractor_format => ("extractor 返回格式（所有字段均为可选）：", "Extractor return format (all fields optional):");
        tui_usage_query_tips => ("💡 提示：", "💡 Tips:");
        tui_usage_query_field_is_valid => ("• isValid: 布尔值，套餐是否有效", "• isValid: Boolean, whether plan is valid");
        tui_usage_query_field_invalid_message => ("• invalidMessage: 字符串，失效原因说明（当 isValid 为 false 时显示）", "• invalidMessage: String, reason for expiration (shown when isValid is false)");
        tui_usage_query_field_remaining => ("• remaining: 数字，剩余额度", "• remaining: Number, remaining quota");
        tui_usage_query_field_unit => ("• unit: 字符串，单位（如 \"USD\"）", "• unit: String, unit (e.g., \"USD\")");
        tui_usage_query_field_plan_name => ("• planName: 字符串，套餐名称", "• planName: String, plan name");
        tui_usage_query_field_total => ("• total: 数字，总额度", "• total: Number, total quota");
        tui_usage_query_field_used => ("• used: 数字，已用额度", "• used: Number, used quota");
        tui_usage_query_field_extra => ("• extra: 字符串，扩展字段，可自由补充需要展示的文本", "• extra: String, custom display text");
        tui_usage_query_tip1 => ("• 变量 {{apiKey}} 和 {{baseUrl}} 会自动替换", "• Variables {{apiKey}} and {{baseUrl}} are automatically replaced");
        tui_usage_query_tip2 => ("• extractor 函数在沙箱环境中执行，支持 ES2020+ 语法", "• Extractor function runs in sandbox environment, supports ES2020+ syntax");
        tui_usage_query_tip3 => ("• 整个配置必须用 () 包裹，形成对象字面量表达式", "• Entire config must be wrapped in () to form object literal expression");
        tui_provider_config_title => ("供应商配置", "Provider Config");
        tui_codex_auth_json_title => ("auth.json (JSON) *", "auth.json (JSON) *");
        tui_codex_config_toml_title => ("config.toml (TOML)", "config.toml (TOML)");
        tui_form_input_title => ("输入", "Input");
        tui_form_editing_title => ("编辑中", "Editing");
        tui_claude_model_config_popup_title => ("模型映射", "Model Mapping");
        tui_claude_model_main_label => ("主模型", "Main Model");
        tui_claude_default_haiku_model_label => ("默认 Haiku 模型", "Default Haiku Model");
        tui_claude_default_sonnet_model_label => ("默认 Sonnet 模型", "Default Sonnet Model");
        tui_claude_default_opus_model_label => ("默认 Opus 模型", "Default Opus Model");
        tui_claude_default_fable_model_label => ("默认 Fable 模型", "Default Fable Model");
        tui_claude_subagent_model_label => ("Subagent 模型", "Subagent Model");
        tui_claude_model_config_open_hint => ("按 Enter 配置 Claude 模型", "Press Enter to configure Claude models");
        tui_form_open_editor_hint => ("按 Enter 打开编辑器", "Press Enter to open editor");
        tui_form_open_page_hint => ("按 Enter 打开", "Press Enter to open");
        tui_claude_model_fill_all_title => ("填充全部模型", "Fill All Models");
        tui_claude_model_fill_all_empty_source => ("当前字段为空，无法填充", "Selected field is empty, nothing to fill");
        tui_hint_press => ("按 ", "Press ");
        tui_hint_auto_fetch_models_from_api => (" 从 API 自动获取模型。", " to auto-fetch models from API.");
        tui_hint_toggle_one_m_declaration => (" 切换 1M 声明。", " to toggle the 1M declaration.");
        tui_model_fetch_search_placeholder => ("输入过滤 或 直接回车使用输入值...", "Type to filter, or press Enter to use input...");
        tui_model_fetch_search_title => ("模型搜索", "Model Search");
        tui_model_fetch_no_models => ("没有获取到模型 (可直接输入并在此回车)", "No models found (type custom and press Enter)");
        tui_model_fetch_no_matches => ("没有匹配结果 (可直接输入并在此回车)", "No matching models (press Enter to use input)");
        tui_model_fetch_results_limited => ("搜索范围已受限，请输入更精确的关键词", "Search is limited; refine the query");
        tui_provider_not_found => ("未找到该供应商。", "Provider not found.");
        tui_provider_title => ("供应商", "Provider");
        tui_provider_add_title => ("新增供应商", "Add Provider");
        tui_provider_empty_title => ("还没有添加任何供应商", "No providers have been added yet");
        tui_provider_loading => ("加载中…", "Loading…");
        tui_provider_empty_subtitle => ("如果你已有配置，请点击\"导入当前配置\"，所有数据将安全保存在 default 供应商中", "If you already have a config, use \"Import Current Config\". Everything will be safely stored in the default provider.");
        tui_mcp_empty_title => ("还没有 MCP 服务器", "No MCP servers yet");
        tui_mcp_empty_subtitle => ("新增一个服务器，或从各应用的现有配置中导入", "Add a server, or import the ones already configured in your apps");
        tui_prompts_empty_title => ("还没有提示词", "No prompts yet");
        tui_prompts_empty_subtitle => ("新增提示词后可在应用间一键切换系统提示", "Add a prompt to switch system prompts with one key");
        tui_key_import_current_config => ("导入当前配置", "import current config");
        tui_key_add_provider => ("添加供应商", "add provider");
        tui_codex_official_no_api_key_tip => ("官方无需填写 API Key，直接保存即可。", "Official provider doesn't require an API key. Just save.");
        tui_toast_codex_official_auth_json_disabled => ("官方模式下不支持编辑 auth.json（切换时会移除）。", "auth.json editing is disabled for the official provider (it will be removed on switch).");
        tui_key_switch => ("切换", "switch");
        tui_key_add_remove => ("添加/移除", "add/remove");
        tui_managed_auth_reauthenticate => ("重新认证", "Reauthenticate");
        tui_managed_auth_reauth_required => ("需要重新认证", "Reauthentication required");
        tui_key_set_default => ("设为默认", "set default");
        tui_key_enable => ("启用", "enable");
        tui_key_edit => ("编辑", "edit");
        tui_key_speedtest => ("测速", "speedtest");
        tui_key_test => ("测试", "test");
        tui_key_stream_check => ("健康检查", "stream check");
        tui_key_launch_temp => ("临时启动", "launch temp");
        tui_stream_check_status_operational => ("正常", "operational");
        tui_stream_check_status_degraded => ("降级", "degraded");
        tui_stream_check_status_failed => ("失败", "failed");
        tui_key_details => ("详情", "details");
        tui_key_view => ("查看", "view");
        tui_key_add => ("新增", "add");
        tui_key_add_account => ("新增账号", "add account");
        tui_key_copy => ("复制", "copy");
        tui_key_delete => ("删除", "delete");
        tui_key_import => ("导入", "import");
        tui_key_failover => ("管理故障转移", "manage failover");
        tui_key_install => ("安装", "install");
        tui_key_uninstall => ("卸载", "uninstall");
        tui_key_check_updates => ("检查更新", "check updates");
        tui_key_update => ("更新", "update");
        tui_key_update_all => ("全部更新", "update all");
        tui_key_discover => ("发现", "discover");
        tui_key_more => ("更多", "more");
        tui_key_unmanaged => ("已有", "existing");
        tui_key_repos => ("仓库", "repos");
        tui_key_sync => ("同步", "sync");
        tui_key_sync_method => ("同步方式", "sync method");
        tui_key_search => ("搜索", "search");
        tui_key_source => ("来源", "Source");
        tui_key_repo_manager => ("仓库管理", "Manage repos");
        tui_key_refresh => ("刷新", "refresh");
        tui_key_rebuild_codex_usage => ("重建 Codex 用量", "rebuild Codex usage");
        tui_key_backup_and_rebuild => ("备份并重建", "back up and rebuild");
        tui_key_start_proxy => ("启动代理", "start proxy");
        tui_key_stop_proxy => ("停止代理", "stop proxy");
        tui_key_proxy_on => ("代理开", "proxy on");
        tui_key_proxy_off => ("代理关", "proxy off");
        tui_key_focus => ("切换窗口", "next pane");
        tui_key_pane => ("切换面板", "switch panel");
        tui_key_toggle => ("启用/禁用", "toggle");
        tui_key_apps => ("应用", "apps");
        tui_key_activate => ("激活", "activate");
        tui_key_deactivate => ("取消激活", "deactivate");
        tui_key_open => ("打开", "open");
        tui_key_login => ("登录", "login");
        tui_key_open_directory => ("打开目录", "open dir");
        tui_key_create => ("新建", "create");
        tui_key_rename => ("重命名", "rename");
        tui_key_apply => ("应用", "apply");
        tui_key_extract => ("提取", "extract");
        tui_key_format => ("格式化", "format");
        tui_key_edit_snippet => ("编辑片段", "edit snippet");
        tui_key_close => ("关闭", "close");
        tui_key_exit => ("退出", "exit");
        tui_key_cancel => ("取消", "cancel");
        tui_key_cancel_login => ("取消登录", "cancel login");
        tui_key_keep_waiting => ("继续等待", "keep waiting");
        tui_key_submit => ("提交", "submit");
        tui_key_yes => ("确认", "confirm");
        tui_key_confirm => ("确认", "Confirm");
        tui_key_use_auto => ("使用自动", "use auto");
        tui_key_keep_current => ("保留当前", "keep current");
        tui_key_switch_to_manual => ("切到手动", "switch to manual");
        tui_key_no => ("返回", "back");
        tui_key_scroll => ("滚动", "scroll");
        tui_key_page => ("翻页", "page");
        tui_key_restore => ("恢复", "restore");
        tui_key_sessions_project => ("项目", "project");
        tui_key_takeover => ("接管", "take over");
        tui_key_save => ("保存", "save");
        tui_key_external_editor => ("外部编辑器", "external editor");
        tui_key_save_and_exit => ("保存并退出", "save & exit");
        tui_key_exit_without_save => ("不保存退出", "exit w/o save");
        tui_key_edit_mode => ("编辑", "edit");
        tui_key_clear => ("清除", "clear");
        tui_key_move => ("移动", "move");
        tui_key_column => ("切换列", "switch column");
        tui_key_exit_edit => ("退出编辑", "exit edit");
        tui_key_select => ("选择", "select");
        tui_key_manage => ("管理", "Manage");
        tui_key_help => ("帮助", "Help");
        tui_key_fetch_model => ("获取模型", "fetch model");
        tui_key_fill_all => ("填充全部", "fill all");
        tui_key_deactivate_active => ("取消激活(当前)", "deactivate active");
        tui_prompt_no_active_summary => ("未激活", "no active prompt");
        tui_provider_list_keys => ("按键：a=新增  e=编辑  Space=切换  /=搜索", "Keys: a=add  e=edit  Space=switch  /=filter");
        tui_common_snippet_keys => ("按键：e=编辑  c=清除  a=应用  Esc=返回", "Keys: e=edit  c=clear  a=apply  Esc=back");
        tui_settings_header_language => ("语言", "Language");
        tui_settings_theme_label => ("主题", "Theme");
        tui_settings_icons_label => ("图标", "Icons");
        tui_settings_header_setting => ("设置项", "Setting");
        tui_settings_header_value => ("值", "Value");
        tui_settings_title => ("设置", "Settings");
        tui_settings_managed_accounts_title => ("托管账号", "Managed Accounts");
        tui_managed_accounts_follow_default => ("跟随默认账号", "Follow default");
        tui_managed_accounts_not_loaded => ("未加载", "Not loaded");
        tui_managed_accounts_not_authenticated => ("未认证", "Not authenticated");
        tui_managed_accounts_summary_loading => ("ChatGPT · 正在加载", "ChatGPT · loading");
        tui_managed_accounts_summary_not_loaded => ("ChatGPT · 未加载", "ChatGPT · not loaded");
        tui_managed_accounts_summary_empty => ("ChatGPT · 未认证 · 按 a 新增账号", "ChatGPT · not authenticated · press a to add account");
        tui_managed_accounts_chatgpt_provider => ("ChatGPT", "ChatGPT");
        tui_managed_accounts_provider_column => ("服务", "Service");
        tui_managed_accounts_list_title => ("账号列表", "Accounts");
        tui_managed_accounts_details_title => ("账号详情", "Account Details");
        tui_managed_accounts_account_label => ("账号", "Account");
        tui_managed_accounts_account_id_label => ("账号 ID", "Account ID");
        tui_managed_accounts_auth_status_label => ("状态", "Status");
        tui_managed_accounts_authenticated => ("已认证", "Authenticated");
        tui_managed_accounts_default => ("默认", "default");
        tui_managed_accounts_default_account_label => ("默认账号", "Default Account");
        tui_managed_accounts_authenticated_at_label => ("认证时间", "Authenticated At");
        tui_managed_accounts_login_with_chatgpt => ("登录 ChatGPT", "Log in with ChatGPT");
        tui_managed_accounts_login_status => ("登录状态", "Login Status");
        tui_managed_accounts_login_waiting => ("等待浏览器确认...", "Waiting for browser confirmation...");
        tui_managed_accounts_login_idle => ("未进行登录。", "No login in progress.");
        tui_confirm_managed_auth_cancel_title => ("取消登录？", "Cancel Login?");
        tui_confirm_managed_auth_cancel_message => ("当前 ChatGPT 登录流程仍在等待浏览器确认。按 Enter 确认取消，按 Esc 返回继续等待。", "The ChatGPT login flow is still waiting for browser confirmation. Press Enter to cancel, or Esc to keep waiting.");
        tui_settings_visible_apps_label => ("可见应用", "Visible Apps");
        tui_settings_visible_apps_mode_label => ("可见应用模式", "Visible Apps Mode");
        tui_settings_visible_apps_mode_auto => ("自动", "auto");
        tui_settings_visible_apps_mode_manual => ("手动", "manual");
        tui_settings_visible_apps_title => ("选择可见应用", "Choose Visible Apps");
        tui_settings_proxy_title => ("本地代理", "Local Proxy");
        tui_settings_proxy_listen_address_label => ("监听地址", "Listen Address");
        tui_settings_proxy_listen_port_label => ("监听端口", "Listen Port");
        tui_settings_proxy_listen_address_prompt => ("输入监听地址（如 127.0.0.1 / localhost / 0.0.0.0）", "Enter listen address (for example 127.0.0.1 / localhost / 0.0.0.0)");
        tui_settings_proxy_listen_port_prompt => ("输入监听端口（1024-65535）", "Enter listen port (1024-65535)");
        tui_settings_openclaw_config_dir_label => ("OpenClaw 配置目录", "OpenClaw Config Directory");
        tui_settings_openclaw_config_dir_prompt => ("输入 OpenClaw 配置目录；留空恢复默认 ~/.openclaw", "Enter the OpenClaw config directory; leave empty to use ~/.openclaw");
        tui_settings_pi_config_dir_label => ("Pi 配置目录", "Pi Config Directory");
        tui_settings_pi_config_dir_prompt => ("输入 Pi agent 配置目录；留空恢复默认 ~/.pi/agent", "Enter the Pi agent config directory; leave empty to use ~/.pi/agent");
        tui_settings_agy_config_dir_label => ("Antigravity 配置目录", "Antigravity Config Directory");
        tui_settings_agy_config_dir_prompt => ("输入 Antigravity 根目录（或 antigravity/config 子目录）；留空恢复默认 ~/.gemini", "Enter the Antigravity root directory (or config/antigravity subdir); leave empty to use ~/.gemini");
        tui_settings_preferred_editor_label => ("外部编辑器", "External Editor");
        tui_settings_preferred_editor_prompt => ("输入编辑器命令（如 nvim 或 code --wait）；留空清除当前选择", "Enter an editor command (for example nvim or code --wait); leave empty to clear the selection");
        tui_settings_preferred_editor_not_set => ("未设置", "Not set");
        tui_settings_preferred_editor_custom => ("自定义命令…", "Custom command…");
        tui_settings_proxy_restart_hint => ("修改监听地址或端口后，需先停止并重新开启本地代理才能生效", "Changes to listen address or port require stopping and restarting the local proxy");
        tui_toast_proxy_listen_address_invalid => ("地址无效，请输入有效的 IPv4 地址、localhost 或 0.0.0.0", "Invalid address. Enter a valid IPv4 address, localhost, or 0.0.0.0");
        tui_toast_proxy_listen_port_invalid => ("端口无效，请输入 1024-65535 之间的数字", "Invalid port. Enter a number between 1024 and 65535");
        tui_toast_proxy_settings_saved => ("本地代理配置已保存。", "Local proxy settings saved.");
        tui_toast_proxy_settings_restart_required => ("本地代理正在运行；新监听地址/端口会在重启代理后生效。", "The local proxy is running; the new listen address/port will apply after restart.");
        tui_toast_proxy_settings_stop_proxy_before_edit_address => ("本地代理正在运行。请先停止代理，再修改监听地址。", "The local proxy is running. Stop it before editing listen address.");
        tui_toast_proxy_settings_stop_app_route_before_edit_port => ("当前应用正在使用代理。请先停止当前应用的代理路由，再修改监听端口。", "This app is using the proxy. Stop this app's proxy route before editing listen port.");
        tui_toast_openclaw_config_dir_saved => ("OpenClaw 配置目录已保存。", "OpenClaw config directory saved.");
        tui_toast_pi_config_dir_saved => ("Pi 配置目录已保存。", "Pi config directory saved.");
        tui_toast_agy_config_dir_saved => ("Antigravity 配置目录已保存。", "Antigravity config directory saved.");
        tui_toast_preferred_editor_saved => ("外部编辑器设置已保存。", "External editor setting saved.");
        tui_toast_openclaw_config_dir_sync_skipped => ("目标 OpenClaw 目录尚未初始化；已保存设置，但暂未同步 live 配置。", "The target OpenClaw directory is not initialized yet; the setting was saved but live sync was skipped.");
        tui_toast_visible_apps_zero_selection_warning => ("至少保留一个可见应用。", "Keep at least one app visible.");
        tui_toast_visible_apps_saved => ("可见应用已保存。", "Visible apps saved.");
        tui_visible_apps_auto_prompt_title => ("可见应用自动检测", "Visible App Auto Detection");
        tui_visible_apps_auto_prompt_message => ("CC Switch 可以根据已安装的本地 CLI 显示应用，并隐藏未安装的应用。", "CC Switch can show installed apps and hide apps that are not installed.");
        tui_visible_apps_manual_switch_prompt_title => ("切换到手动模式", "Switch to Manual Mode");
        tui_visible_apps_manual_switch_prompt_message => ("自动模式下不可直接调整可见应用。切换到手动模式并应用这次更改？", "Visible apps cannot be changed directly in auto mode. Switch to manual mode and apply this change?");
        tui_config_title => ("配置", "Configuration");
        tui_skills_install_title => ("安装 Skill", "Install Skill");
        tui_skills_check_updates_title => ("检查 Skill 更新", "Check Skill Updates");
        tui_skills_update_title => ("更新 Skill", "Update Skills");
        tui_skills_install_prompt => ("输入技能目录，或完整标识（owner/name:directory）：", "Enter a skill directory, or a full key (owner/name:directory):");
        tui_skills_uninstall_title => ("卸载 Skill", "Uninstall Skill");
        tui_skills_discover_title => ("发现 Skills", "Discover Skills");
        tui_skills_discover_prompt => ("输入关键词（留空显示全部）：", "Enter a keyword (leave empty to show all):");
        tui_skills_discover_query_empty => ("全部", "all");
        tui_skills_discover_hint => ("按 Tab 切换仓库/skills.sh，按 f 搜索，按 r 管理技能仓库。", "Press Tab to switch repositories/skills.sh, f to search, or r to manage repositories.");
        tui_skills_discover_empty => ("暂无结果", "No results");
        tui_skills_skillssh_search_prompt => ("搜索 skills.sh（至少 2 个字符）...", "Search skills.sh (at least 2 characters)...");
        tui_skills_source_repos => ("仓库", "Repos");
        tui_skills_source_switch_hint => ("Tab 切换来源", "Tab to switch source");
        tui_skills_repos_title => ("Skill 仓库", "Skill Repositories");
        tui_skills_repos_hint => ("技能发现会从这里已启用的仓库加载列表。", "Skill discovery loads results from the repositories enabled here.");
        tui_skills_repos_empty => ("未配置任何 Skill 仓库。按 a 添加。", "No skill repositories configured. Press a to add.");
        tui_skills_repos_add_title => ("添加仓库", "Add Repository");
        tui_skills_repos_add_prompt => ("输入 GitHub 仓库（owner/name，可选 @branch）或完整 URL：", "Enter a GitHub repository (owner/name, optional @branch) or a full URL:");
        tui_skills_repos_remove_title => ("移除仓库", "Remove Repository");
        tui_skills_import_title => ("导入已有技能", "Import Existing Skills");
        tui_skills_import_description => ("选择要导入到 CC Switch 统一管理的技能。", "Select skills to import into CC Switch unified management.");
        tui_skills_unmanaged_empty => ("未发现可导入的技能。", "No skills to import found.");
        tui_skills_detail_title => ("Skill 详情", "Skill Detail");
        tui_skill_not_found => ("未找到该 Skill。", "Skill not found.");
        tui_skills_sync_method_label => ("同步方式", "Sync");
        tui_skills_sync_method_title => ("选择 Skills 同步方式", "Select Skill Sync Method");
        tui_settings_skills_sync_method_label => ("Skills 同步方式", "Skill Sync Method");
        tui_settings_skills_storage_location_label => ("技能存储位置", "Skill storage location");
        tui_skills_storage_location_title => ("选择技能存储位置", "Select Skill Storage Location");
        tui_skills_storage_location_loading => ("正在迁移技能并刷新应用部署...", "Moving Skills and refreshing app deployments...");
        tui_skills_update_marker => ("[可更新]", "[update]");
        tui_label_update_status => ("更新状态", "Update");
        tui_skills_update_available => ("有可用更新", "Update available");
        tui_mcp_action_import_existing => ("导入已有", "Import Existing");
        tui_skills_action_import_existing => ("导入已有", "Import Existing");
        tui_skills_empty_title => ("暂无已安装的技能", "No installed skills");
        tui_skills_empty_subtitle => ("从仓库发现并安装技能，或导入已有技能。", "Discover and install skills from repositories, or import existing skills.");
        tui_skills_empty_hint => ("暂无已安装技能。按 f 发现新技能，或按 i 导入已有技能。", "No installed skills. Press f to discover skills, or i to import existing skills.");
        tui_config_item_export => ("导出配置", "Export Config");
        tui_config_item_import => ("导入配置", "Import Config");
        tui_config_item_backup => ("备份配置", "Backup Config");
        tui_config_item_restore => ("恢复配置", "Restore Config");
        tui_config_item_validate => ("验证配置", "Validate Config");
        tui_config_item_common_snippet => ("通用配置片段", "Common Config Snippet");
        tui_config_item_usage_query => ("用量查询", "Usage Query");
        tui_config_item_proxy => ("本地代理", "Local Proxy");
        tui_config_item_openclaw_env => ("环境变量", "Env Variables");
        tui_config_item_openclaw_workspace => ("Workspace 文件管理", "Workspace Files");
        tui_config_item_openclaw_tools => ("工具权限", "Tool Permissions");
        tui_config_item_openclaw_agents => ("Agents 配置", "Agents Config");
        tui_config_item_cloud_sync => ("云同步", "Cloud Sync");
        tui_configure => ("配置", "Configure");
        tui_cloud_sync_backend => ("同步后端", "Backend");
        tui_cloud_sync_status => ("状态", "Status");
        tui_cloud_sync_enabled => ("启用", "Enabled");
        tui_cloud_sync_disabled => ("禁用", "Disabled");
        tui_cloud_sync_remote_path => ("远端路径", "Remote path");
        tui_config_item_s3_configure => ("配置", "Configure");
        tui_config_item_s3_check_connection => ("检查连接", "Check connection");
        tui_config_item_s3_upload => ("上传本地快照", "Upload local snapshot");
        tui_config_item_s3_restore => ("从远端恢复", "Restore remote snapshot");
        tui_config_item_s3_enable => ("启用", "Enable");
        tui_config_item_s3_disable => ("禁用", "Disable");
        tui_config_item_s3_reset => ("重置配置", "Reset settings");
        tui_webdav_reset_title => ("重置 WebDAV 配置", "Reset WebDAV settings");
        tui_webdav_reset_message => ("这会删除本机保存的 WebDAV 地址和访问凭据。远端快照不会被删除。", "This removes the locally saved WebDAV URL and credentials. Remote snapshots are not deleted.");
        tui_s3_reset_title => ("重置 S3 配置", "Reset S3 settings");
        tui_s3_reset_message => ("这会删除本机保存的 S3 Endpoint 和访问凭据。远端快照不会被删除。", "This removes the locally saved S3 endpoint and credentials. Remote snapshots are not deleted.");
        tui_s3_service_preset => ("服务商", "Service preset");
        tui_s3_remote_root => ("远程根目录", "Remote root");
        tui_s3_preset_custom => ("自定义", "Custom");
        tui_s3_bucket_required => ("S3 存储桶不能为空", "S3 bucket is required.");
        tui_s3_region_required => ("S3 区域不能为空", "S3 region is required.");
        tui_s3_access_key_required => ("Access Key ID 不能为空", "Access Key ID is required.");
        tui_s3_secret_key_required => ("Secret Access Key 不能为空", "Secret Access Key is required.");
        tui_webdav_username => ("用户名", "Username");
        tui_webdav_password => ("密码", "Password");
        tui_sync_encryption_key => ("云数据加密密钥", "Encryption Key");
        tui_sync_plaintext_overwrite_title => ("用明文覆盖远端加密数据？", "Overwrite Encrypted Remote Data With Plaintext?");
        tui_sync_plaintext_overwrite_warning => ("远端同步数据当前已加密，但本机未配置加密密钥。继续上传将用明文覆盖远端加密数据。", "Remote sync data is currently encrypted, but no encryption key is set on this device. Uploading now will overwrite it with unencrypted plaintext.");
        tui_toast_sync_encryption_missing_key => ("远端同步数据已加密，请先填写云数据加密密钥。", "Remote sync data is encrypted. Enter your Cloud Data Encryption Key first.");
        tui_toast_sync_encryption_key_mismatch => ("当前设备的云数据加密密钥与远端加密数据不匹配，请填写与其他设备一致的加密密钥。", "This device's Cloud Data Encryption Key does not match the encrypted remote snapshot. Enter the same key used on your other devices.");
        tui_toast_sync_encryption_unsupported => ("远端同步数据使用了不受支持或无效的加密格式，请升级 CC Switch 后重试。", "Remote sync data uses an unsupported or invalid encryption format. Please upgrade CC Switch and try again.");
        tui_webdav_base_url_required => ("WebDAV 地址不能为空", "WebDAV URL is required.");
        tui_toast_s3_settings_saved => ("S3 配置已保存", "S3 settings saved.");
        tui_toast_s3_settings_cleared => ("S3 配置已清除", "S3 settings cleared.");
        tui_s3_loading_title_check_connection => ("正在检查 S3 连接", "Checking S3 connection");
        tui_s3_loading_title_prepare_upload => ("正在读取远端快照", "Inspecting remote snapshot");
        tui_s3_loading_title_upload => ("正在上传 S3 快照", "Uploading S3 snapshot");
        tui_s3_loading_title_restore => ("正在恢复 S3 快照", "Restoring S3 snapshot");
        tui_s3_loading_message => ("网络和快照操作正在后台执行…", "The network and snapshot operation is running in the background…");
        tui_toast_s3_worker_disabled => ("S3 后台任务不可用", "The S3 worker is unavailable.");
        tui_toast_s3_connection_ok => ("S3 连接正常", "S3 connection succeeded.");
        tui_toast_s3_remote_empty => ("远端没有可恢复的 S3 快照", "No restorable S3 snapshot was found on the remote.");
        tui_toast_s3_remote_incompatible => ("远端快照与当前数据库版本不兼容，已阻止恢复", "The remote snapshot is incompatible with this database version. Restore was blocked.");
        tui_toast_s3_upload_ok => ("S3 快照上传完成", "S3 snapshot uploaded.");
        tui_toast_s3_restore_ok => ("S3 快照恢复完成", "S3 snapshot restored.");
        tui_s3_confirm_upload_title => ("确认上传 S3 快照", "Confirm S3 upload");
        tui_s3_confirm_restore_title => ("确认恢复 S3 快照", "Confirm S3 restore");
        tui_config_item_webdav_settings => ("配置", "Configure");
        tui_config_item_webdav_check_connection => ("检查连接", "Check connection");
        tui_config_item_webdav_upload => ("上传本地快照", "Upload local snapshot");
        tui_config_item_webdav_download => ("从远端恢复", "Restore remote snapshot");
        tui_config_item_webdav_enable => ("启用", "Enable");
        tui_config_item_webdav_disable => ("禁用", "Disable");
        tui_config_item_webdav_reset => ("重置 WebDAV 配置", "Reset WebDAV Settings");
        tui_config_item_webdav_jianguoyun_quick_setup => ("坚果云一键配置", "Jianguoyun Quick Setup");
        tui_webdav_settings_editor_title => ("编辑 WebDAV 同步设置（JSON）", "Edit WebDAV Sync Settings (JSON)");
        tui_config_webdav_title => ("WebDAV 同步", "WebDAV Sync");
        tui_openclaw_workspace_files_block_title => ("Workspace 文件", "Workspace Files");
        tui_openclaw_workspace_directory_label => ("工作区目录", "Workspace directory");
        tui_openclaw_workspace_daily_memory_label => ("Daily Memory", "Daily Memory");
        tui_openclaw_workspace_status_exists => ("已存在", "Exists");
        tui_openclaw_workspace_status_missing => ("缺失", "Missing");
        tui_openclaw_tools_description => ("管理 openclaw.json 中的工具权限配置（允许/拒绝列表）", "Manage tool permissions in openclaw.json (allow/deny lists)");
        tui_openclaw_tools_profile_block_title => ("权限档位", "Permission Profile");
        tui_openclaw_tools_rules_block_title => ("规则列表", "Rule Lists");
        tui_openclaw_tools_profile_label => ("配置档位", "Profile");
        tui_openclaw_tools_profile_unset => ("未设置", "Not set");
        tui_openclaw_tools_profile_minimal => ("最小权限", "Minimal");
        tui_openclaw_tools_profile_coding => ("编码", "Coding");
        tui_openclaw_tools_profile_messaging => ("对话", "Messaging");
        tui_openclaw_tools_profile_full => ("完全访问", "Full");
        tui_openclaw_tools_unsupported_profile_title => ("检测到不受支持的工具配置", "Unsupported tools profile detected");
        tui_openclaw_tools_unsupported_profile_label => ("不受支持", "unsupported");
        tui_openclaw_tools_allow_list_label => ("允许列表", "Allow List");
        tui_openclaw_tools_deny_list_label => ("拒绝列表", "Deny List");
        tui_openclaw_tools_pattern_placeholder => ("工具名称或模式", "Tool name or pattern");
        tui_openclaw_tools_add_allow_rule => ("+ 添加允许规则", "+ Add allow rule");
        tui_openclaw_tools_add_deny_rule => ("+ 添加拒绝规则", "+ Add deny rule");
        tui_openclaw_tools_extra_fields_label => ("保留的其他字段", "Preserved extra fields");
        tui_openclaw_tools_save_label => ("保存", "Save");
        tui_openclaw_tools_load_failed_message => ("当前 tools 配置无法加载；请先修复上方解析警告，再编辑工具权限。", "The current tools section could not be loaded. Fix the parse warning above before editing tool permissions.");
        tui_toast_openclaw_tools_save_blocked_parse_error => ("请先修复 OpenClaw 工具配置解析警告，再保存工具权限", "Fix OpenClaw tools parse warnings before saving tool permissions");
        tui_toast_openclaw_tools_rule_empty => ("工具规则不能为空", "Tool rule cannot be empty");
        tui_openclaw_agents_description => ("管理 openclaw.json 中的 agents.defaults 配置（默认模型、运行参数等）", "Manage agents.defaults in openclaw.json (default model, runtime parameters, etc.)");
        tui_openclaw_agents_model_section => ("模型配置", "Model Configuration");
        tui_openclaw_agents_primary_model => ("默认模型", "Default Model");
        tui_openclaw_agents_not_set => ("未设置", "Not set");
        tui_openclaw_agents_fallback_models => ("回退模型", "Fallback Models");
        tui_openclaw_agents_add_fallback => ("添加回退模型", "Add fallback model");
        tui_openclaw_agents_add_fallback_disabled => ("没有可添加的回退模型了", "No fallback models available to add");
        tui_openclaw_agents_not_configured_suffix => ("供应商未配置", "not configured");
        tui_openclaw_agents_runtime_section => ("运行参数", "Runtime Parameters");
        tui_openclaw_agents_workspace => ("工作区路径", "Workspace Path");
        tui_openclaw_agents_timeout => ("超时时间（秒）", "Timeout (seconds)");
        tui_openclaw_agents_context_tokens => ("上下文 Token 数", "Context Tokens");
        tui_openclaw_agents_max_concurrent => ("最大并发数", "Max Concurrent");
        tui_openclaw_agents_preserved_runtime_notice => ("非标准运行参数会在你替换它们之前保持原样保存。", "Non-standard runtime values are preserved until you replace them.");
        tui_openclaw_agents_preserved_fields_label => ("保留字段", "Preserved Fields");
        tui_openclaw_agents_legacy_timeout_title => ("检测到旧版超时字段", "Legacy timeout detected");
        tui_openclaw_agents_legacy_timeout_description => ("当前配置仍在使用 agents.defaults.timeout。保存本页面时会迁移为 timeoutSeconds。", "This config still uses agents.defaults.timeout. Saving here will migrate it to timeoutSeconds.");
        tui_openclaw_agents_legacy_timeout_invalid_description => ("当前配置仍在使用 agents.defaults.timeout，但该值无法自动迁移。请先改为数字，或清空该字段后再保存。", "This config still uses agents.defaults.timeout, but the current value cannot be migrated automatically. Change it to a number or clear the field before saving.");
        tui_openclaw_agents_load_failed_message => ("当前 agents.defaults 配置无法加载；请先修复上方解析警告，再编辑 Agents 配置。", "The current agents.defaults section could not be loaded. Fix the parse warning above before editing agents defaults.");
        tui_openclaw_agents_save_label => ("保存", "Save");
        tui_toast_openclaw_agents_save_blocked_parse_error => ("请先修复 OpenClaw agents.defaults 解析警告，再保存 Agents 配置", "Fix OpenClaw agents parse warnings before saving agents defaults");
        tui_toast_openclaw_agents_save_blocked_legacy_timeout => ("请先处理 agents.defaults.timeout，再保存 Agents 配置", "Resolve agents.defaults.timeout before saving agents config");
        tui_openclaw_config_env_editor_title => ("编辑环境变量 (JSON)", "Edit Env Variables (JSON)");
        tui_openclaw_config_env_description => ("管理 openclaw.json 中的环境变量映射；保存时会写回 env.vars。", "Manage the environment variable map in openclaw.json; saving writes back to env.vars.");
        tui_openclaw_config_env_empty => ("未配置环境变量", "No environment variables configured");
        tui_openclaw_config_tools_editor_title => ("编辑工具权限 (JSON)", "Edit Tool Permissions (JSON)");
        tui_openclaw_config_agents_editor_title => ("编辑 Agents 配置 (JSON)", "Edit Agents Config (JSON)");
        tui_openclaw_config_warning_title => ("OpenClaw 配置告警", "OpenClaw Health Warnings");
        tui_openclaw_config_file_label => ("配置文件", "Config file");
        tui_openclaw_config_section_label => ("当前配置", "Section");
        tui_openclaw_config_warning_state_label => ("告警状态", "Warnings");
        tui_openclaw_config_warning_present => ("发现告警", "Warnings detected");
        tui_openclaw_config_warning_clean => ("正常", "Healthy");
        tui_openclaw_config_path_not_available => ("不可用", "n/a");
        tui_openclaw_daily_memory_title => ("Daily Memory", "Daily Memory");
        tui_openclaw_daily_memory_directory_label => ("Memory 目录", "Memory directory");
        tui_openclaw_daily_memory_create_title => ("新建 Daily Memory", "Create Daily Memory");
        tui_openclaw_daily_memory_create_prompt => ("输入文件名（YYYY-MM-DD.md）：", "Enter a filename (YYYY-MM-DD.md):");
        tui_openclaw_daily_memory_invalid_filename => ("文件名无效，请使用 YYYY-MM-DD.md。", "Invalid filename. Use YYYY-MM-DD.md.");
        tui_openclaw_daily_memory_delete_title => ("删除 Daily Memory", "Delete Daily Memory");
        tui_openclaw_daily_memory_empty => ("还没有 Daily Memory 文件。按 a 新建。", "No daily memory files yet. Press a to create one.");
        tui_openclaw_daily_memory_search_empty => ("没有匹配的 Daily Memory 文件。", "No matching daily memory files.");
        tui_webdav_jianguoyun_setup_title => ("坚果云一键配置", "Jianguoyun Quick Setup");
        tui_webdav_jianguoyun_username_prompt => ("请输入坚果云账号（通常是邮箱）：", "Enter your Jianguoyun account (usually email):");
        tui_webdav_jianguoyun_app_password_prompt => ("请输入坚果云第三方应用密码：", "Enter your Jianguoyun app password:");
        tui_webdav_loading_title_check_connection => ("WebDAV 检查连接", "WebDAV Check Connection");
        tui_webdav_loading_title_upload => ("WebDAV 上传", "WebDAV Upload");
        tui_webdav_loading_title_download => ("WebDAV 下载", "WebDAV Download");
        tui_webdav_loading_title_quick_setup => ("坚果云一键配置", "Jianguoyun Quick Setup");
        tui_webdav_loading_message => ("正在处理 WebDAV 请求，请稍候…", "Processing WebDAV request, please wait...");
        tui_config_item_reset => ("重置配置", "Reset Config");
        tui_config_item_show_full => ("查看完整配置", "Show Full Config");
        tui_config_item_show_path => ("显示配置路径", "Show Config Path");
        tui_hint_esc_close => ("Esc = 关闭", "Esc = Close");
        tui_hint_enter_submit_esc_cancel => ("Enter = 提交, Esc = 取消", "Enter = Submit, Esc = Cancel");
        tui_hint_enter_restore_esc_cancel => ("Enter = 恢复, Esc = 取消", "Enter = restore, Esc = cancel");
        tui_backup_picker_title => ("选择备份（Enter 恢复）", "Select Backup (Enter to restore)");
        tui_toast_provider_already_in_use => ("已在使用该供应商。", "Already using this provider.");
        tui_toast_provider_cannot_delete_current => ("不能删除当前供应商。", "Cannot delete current provider.");
        tui_toast_provider_managed_by_hermes => ("该供应商由 Hermes 管理，请在 Hermes Web UI 中编辑。", "This provider is managed by Hermes. Edit it in the Hermes Web UI.");
        tui_toast_provider_cannot_remove_default_model => ("被当前默认模型引用的供应商不能直接从配置中移除。", "A provider referenced by the current default model cannot be removed from config directly.");
        tui_toast_provider_default_requires_live_config => ("请先将该供应商添加到配置中，再设为默认。", "Add this provider to config before setting it as default.");
        tui_toast_provider_default_model_missing => ("该供应商缺少可设为默认的主模型。", "This provider has no primary model to set as default.");
        tui_toast_provider_removed_from_config => ("已从当前 OpenClaw 配置中移除该供应商。", "Provider removed from the current OpenClaw config.");
        tui_confirm_delete_provider_title => ("删除供应商", "Delete Provider");
        tui_confirm_remove_provider_title => ("移除供应商", "Remove Provider");
        tui_mcp_add_title => ("新增 MCP 服务器", "Add MCP Server");
        tui_mcp_type_title => ("选择 MCP 连接类型", "Select MCP Transport");
        tui_mcp_env_title => ("MCP 环境变量", "MCP Env");
        tui_mcp_env_add_entry_title => ("新增环境变量", "Add Env Entry");
        tui_mcp_env_edit_entry_title => ("编辑环境变量", "Edit Env Entry");
        tui_mcp_env_empty_state => ("暂无环境变量。", "No env entries yet.");
        tui_mcp_headers_add_entry_title => ("新增 Header", "Add Header");
        tui_mcp_headers_edit_entry_title => ("编辑 Header", "Edit Header");
        tui_mcp_headers_empty_state => ("暂无 Headers。", "No headers yet.");
        tui_toast_provider_no_api_url => ("该供应商未配置 API URL。", "No API URL configured for this provider.");
        tui_confirm_delete_mcp_title => ("删除 MCP 服务器", "Delete MCP Server");
        tui_prompt_rename_title => ("编辑提示词", "Edit Prompt");
        tui_prompt_create_title => ("创建提示词", "Create Prompt");
        tui_prompt_create_prompt => ("输入提示词名称：", "Enter a prompt name:");
        tui_prompt_rename_prompt => ("输入新的提示词名称：", "Enter a new prompt name:");
        tui_label_prompt_metadata => ("提示词元信息", "Prompt Metadata");
        tui_toast_prompt_no_active_to_deactivate => ("没有可停用的活动提示词。", "No active prompt to deactivate.");
        tui_toast_prompt_cannot_delete_active => ("不能删除正在启用的提示词。", "Cannot delete the active prompt.");
        tui_confirm_delete_prompt_title => ("删除提示词", "Delete Prompt");
        tui_confirm_import_prompt_title => ("导入现有提示词", "Import Existing Prompt");
        tui_prompt_default_name => ("默认提示词", "Default Prompt");
        tui_toast_prompt_import_candidate_missing => ("没有可导入的现有提示词文件。", "No existing prompt file is available to import.");
        tui_toast_prompt_edit_not_implemented => ("提示词编辑尚未实现。", "Prompt editing not implemented yet.");
        tui_toast_prompt_edit_finished => ("提示词编辑完成", "Prompt edit finished");
        tui_toast_prompt_name_empty => ("提示词名称不能为空。", "Prompt name cannot be empty.");
        tui_config_paths_title => ("配置路径", "Configuration Paths");
        tui_config_export_title => ("导出配置", "Export Configuration");
        tui_config_export_prompt => ("导出路径：", "Export path:");
        tui_config_import_title => ("导入配置", "Import Configuration");
        tui_config_import_prompt => ("从路径导入：", "Import from path:");
        tui_config_backup_title => ("备份配置", "Backup Configuration");
        tui_config_backup_prompt => ("可选名称（留空使用默认值）：", "Optional name (empty for default):");
        tui_toast_no_backups_found => ("未找到备份。", "No backups found.");
        tui_config_reset_title => ("重置配置", "Reset Configuration");
        tui_config_reset_message => ("重置为默认配置？（这将覆盖当前配置）", "Reset to default configuration? (This will overwrite your current config)");
        tui_toast_export_path_empty => ("导出路径为空。", "Export path is empty.");
        tui_toast_import_path_empty => ("导入路径为空。", "Import path is empty.");
        tui_toast_command_empty => ("命令为空。", "Command is empty.");
        tui_toast_url_empty => ("URL 为空。", "URL is empty.");
        tui_toast_mcp_id_exists => ("MCP 服务器 ID 已存在。", "MCP server ID already exists.");
        tui_toast_mcp_env_key_empty => ("环境变量 Key 不能为空。", "Env key cannot be empty.");
        tui_toast_mcp_header_key_empty => ("Header 名称不能为空。", "Header name cannot be empty.");
        tui_confirm_restore_backup_title => ("恢复备份", "Restore Backup");
        tui_confirm_rebuild_codex_usage_title => ("确认重建 Codex 用量", "Rebuild Codex usage?");
        tui_confirm_rebuild_codex_usage_message => ("将先备份数据库，再清除 Codex 会话明细与汇总，并从本地 rollout 日志重新导入。\n\n源 JSONL 已删除的历史无法恢复；缺少父 rollout 的分支会暂缓导入。", "The database will be backed up first. Codex session details and rollups will then be cleared and re-imported from local rollout logs.\n\nHistory with deleted source JSONL cannot be recovered. Forks with a missing parent rollout will be deferred.");
        tui_toast_codex_usage_rebuild_running => ("Codex 用量重建已在进行中。", "Codex usage rebuild is already running.");
        tui_toast_codex_usage_rebuild_unavailable => ("会话用量工作线程未运行，无法重建 Codex 用量。", "The session usage worker is unavailable; Codex usage cannot be rebuilt.");
        tui_toast_speedtest_finished => ("测速完成。", "Speedtest finished.");
        tui_toast_speedtest_disabled => ("本次会话测速不可用。", "Speedtest is disabled for this session.");
        tui_toast_local_env_check_disabled => ("本次会话本地环境检查不可用。", "Local environment check is disabled for this session.");
        tui_toast_stream_check_finished => ("健康检查完成。", "Stream check finished.");
        tui_toast_stream_check_disabled => ("本次会话健康检查不可用。", "Stream check is disabled for this session.");
        tui_toast_quota_not_available => ("当前供应商没有官方额度查询。", "This provider has no official quota query.");
        tui_toast_model_fetch_worker_disabled => ("本次会话模型获取后台任务不可用。", "Model fetch worker is disabled for this session.");
        tui_error_managed_auth_worker_unavailable => ("托管账号后台任务不可用。", "Managed accounts worker unavailable.");
        tui_toast_managed_auth_login_expired => ("登录已过期。", "Login expired.");
        tui_toast_managed_auth_login_started => ("ChatGPT 登录已开始。", "ChatGPT login started.");
        tui_toast_managed_auth_login_cancelled => ("ChatGPT 登录已取消。", "ChatGPT login cancelled.");
        tui_toast_managed_auth_default_updated => ("默认账号已更新。", "Default account updated.");
        tui_toast_managed_auth_account_removed => ("账号已移除。", "Account removed.");
        tui_toast_webdav_worker_disabled => ("本次会话 WebDAV 后台任务不可用。", "WebDAV worker is disabled for this session.");
        tui_error_skills_worker_unavailable => ("Skills 后台任务不可用。", "Skills worker unavailable.");
        tui_toast_skill_already_installed => ("该 Skill 已安装。", "Skill already installed.");
        tui_toast_skill_spec_empty => ("Skill 不能为空。", "Skill spec is empty.");
        tui_toast_skill_apps_updated => ("Skill 应用已更新。", "Skill apps updated.");
        tui_toast_skills_synced => ("Skills 同步完成。", "Skills synced.");
        tui_toast_repo_spec_empty => ("仓库不能为空。", "Repository is empty.");
        tui_error_repo_spec_empty => ("仓库不能为空。", "Repository cannot be empty.");
        tui_error_repo_spec_invalid => ("仓库格式无效。请使用 owner/name 或 https://github.com/owner/name", "Invalid repo format. Use owner/name or https://github.com/owner/name");
        tui_toast_repo_added => ("仓库已添加。", "Repository added.");
        tui_toast_repo_removed => ("仓库已移除。", "Repository removed.");
        tui_codex_provider_switched_restart_notice => ("Codex 供应商已切换。请重启 Codex；SSH 远程项目请重新连接。", "Codex provider switched. Restart Codex; reconnect SSH remote projects.");
        tui_toast_codex_history_restore_failed => ("还原官方会话历史失败，请重试", "Failed to restore official session history, please try again");
        tui_toast_codex_history_restore_nothing => ("当前 Codex 目录没有可恢复的迁移备份", "No restorable migration backup for the current Codex directory");
        tui_toast_codex_history_restore_skipped_toggle_on => ("统一会话历史开关已重新开启，已跳过还原", "Unified session history was re-enabled; restore skipped");
        tui_toast_codex_history_change_in_progress => ("Codex 会话历史设置正在保存，请稍候。", "Codex session history setting is being saved; please wait.");
        tui_toast_no_unmanaged_selected => ("请至少选择一个要导入的技能。", "Select at least one skill to import.");
        tui_toast_provider_deleted => ("供应商已删除。", "Provider deleted.");
        tui_toast_provider_add_finished => ("供应商新增流程已完成。", "Provider add flow finished.");
        tui_toast_provider_add_missing_fields => ("请填写 name，id 会自动生成。", "Please fill in name. id will be generated automatically.");
        tui_toast_provider_missing_name => ("请填写 name，id 会自动生成。", "Please fill in name. id will be generated automatically.");
        tui_toast_provider_add_failed => ("新增供应商失败。", "Failed to add provider.");
        tui_toast_provider_edit_finished => ("供应商编辑流程已完成。", "Provider edit flow finished.");
        tui_toast_mcp_updated => ("MCP 已更新。", "MCP updated.");
        tui_toast_mcp_upserted => ("MCP 服务器已保存。", "MCP server saved.");
        tui_toast_mcp_missing_fields => ("请在 JSON 中填写 id 和 name。", "Please fill in id and name in JSON.");
        tui_toast_mcp_server_deleted => ("MCP 服务器已删除。", "MCP server deleted.");
        tui_toast_mcp_server_not_found => ("未找到 MCP 服务器。", "MCP server not found.");
        tui_toast_prompt_activated => ("提示词已启用。", "Prompt activated.");
        tui_toast_prompt_deactivated => ("提示词已停用。", "Prompt deactivated.");
        tui_toast_prompt_deleted => ("提示词已删除。", "Prompt deleted.");
        tui_toast_prompt_created => ("提示词已创建。", "Prompt created.");
        tui_toast_prompt_renamed => ("提示词已重命名。", "Prompt renamed.");
        tui_toast_imported_config => ("配置已导入。", "Imported config.");
        tui_toast_no_config_file_to_backup => ("没有可备份的配置文件。", "No config file to backup.");
        tui_toast_restored_from_backup => ("已从备份恢复。", "Restored from backup.");
        tui_toast_webdav_settings_saved => ("WebDAV 同步设置已保存。", "WebDAV sync settings saved.");
        tui_toast_proxy_takeover_requires_running => ("前台代理未运行，请先启动 `cc-switch proxy serve`。", "Foreground proxy is not running. Start `cc-switch proxy serve` first.");
        tui_error_proxy_worker_unavailable => ("代理任务不可用。", "Proxy worker unavailable.");
        tui_toast_webdav_settings_cleared => ("WebDAV 同步设置已清空。", "WebDAV sync settings cleared.");
        tui_toast_webdav_connection_ok => ("WebDAV 连接检查通过。", "WebDAV connection check passed.");
        tui_toast_webdav_upload_ok => ("WebDAV 上传完成。", "WebDAV upload completed.");
        tui_toast_webdav_download_ok => ("WebDAV 下载完成。", "WebDAV download completed.");
        tui_webdav_v1_migration_title => ("发现旧版同步数据", "Legacy sync data detected");
        tui_webdav_v1_migration_message => ("远端存在 V1 格式的同步数据，是否迁移到 V2？\n迁移将下载旧数据、应用到本地、重新上传为新格式，并清理旧数据。", "V1 sync data found on remote. Migrate to V2?\nThis will download old data, apply locally, re-upload as V2, and clean up V1 data.");
        tui_webdav_loading_title_v1_migration => ("V1 → V2 迁移", "V1 → V2 Migration");
        tui_toast_webdav_v1_migration_ok => ("V1 → V2 迁移完成，旧数据已清理。", "V1 → V2 migration completed, old data cleaned up.");
        tui_toast_webdav_jianguoyun_configured => ("坚果云一键配置完成，连接检查通过。", "Jianguoyun quick setup completed and connection verified.");
        tui_toast_webdav_username_empty => ("请输入 WebDAV 用户名。", "Please enter a WebDAV username.");
        tui_toast_webdav_password_empty => ("请输入 WebDAV 第三方应用密码。", "Please enter a WebDAV app password.");
        tui_toast_config_file_does_not_exist => ("配置文件不存在。", "Config file does not exist.");
        tui_config_validation_title => ("配置校验", "Config Validation");
        tui_config_validation_failed_title => ("配置校验失败", "Config Validation Failed");
        tui_config_validation_ok => ("✓ 配置是有效的 JSON", "✓ Configuration is valid JSON");
        tui_toast_validation_passed => ("校验通过。", "Validation passed.");
        tui_toast_config_reset_to_defaults => ("配置已重置为默认值。", "Config reset to defaults.");
        tui_sessions_title => ("会话管理", "Sessions");
        tui_sessions_actions_title => ("操作", "Actions");
        tui_sessions_overview_title => ("概述", "Overview");
        tui_sessions_overview_time_label => ("时间", "Time");
        tui_sessions_overview_workdir_label => ("工作目录", "Work Dir");
        tui_sessions_overview_summary_label => ("标题", "Title");
        tui_sessions_overview_tokens_label => ("Token", "Tokens");
        tui_sessions_messages_title => ("消息", "Messages");
        tui_sessions_empty_title => ("未找到本地会话", "No local sessions found");
        tui_sessions_empty_subtitle => ("会话元数据来自本地会话文件；可用的费用和 token 小计会从本地用量数据库异步加载。", "Session metadata comes from local session files; available Cost and token subtotals load asynchronously from local usage databases.");
        tui_sessions_error_title => ("会话扫描失败", "Session scan failed");
        tui_sessions_loading_summary => ("正在扫描本地会话…", "Scanning local sessions…");
        tui_sessions_project_picker_title => ("项目范围", "Project scope");
        tui_sessions_project_filter_title => ("筛选项目", "Filter projects");
        tui_sessions_project_filter_placeholder => ("输入名称或路径…", "Type a name or path…");
        tui_sessions_all_projects => ("全部项目", "All projects");
        tui_sessions_unknown_project => ("未知目录", "Unknown directory");
        tui_sessions_projects_loading => ("正在读取项目目录…", "Loading project directories…");
        tui_sessions_projects_no_matches => ("没有匹配的项目", "No matching projects");
        tui_sessions_project_filtering => ("正在应用范围…", "Applying scope…");
        tui_pagination_next_trigger => ("↓ 再次下滚 / Enter：下一页", "↓ Scroll again / Enter: next page");
        tui_pagination_next_trigger_compact => ("↓ 下一页 · Enter", "↓ Next page · Enter");
        tui_pagination_next_trigger_minimal => ("↓ 下一页", "↓ Next");
        tui_pagination_previous_trigger => ("↑ 再次上滚 / Enter：上一页", "↑ Scroll again / Enter: previous page");
        tui_pagination_previous_trigger_compact => ("↑ 上一页 · Enter", "↑ Previous · Enter");
        tui_pagination_previous_trigger_minimal => ("↑ 上一页", "↑ Previous");
        tui_pagination_preparing_next => ("正在准备下一页…", "Preparing next page…");
        tui_pagination_next_ready => ("下一页已就绪", "Next page ready");
        tui_pagination_load_failed => ("加载失败 · Enter 重试", "Load failed · Enter to retry");
        tui_pagination_load_failed_move_retry => ("加载失败 · 再次移动重试", "Load failed · Move again to retry");
        tui_sessions_header_provider => ("来源", "Provider");
        tui_sessions_header_title => ("标题", "Title");
        tui_sessions_header_time => ("时间", "Time");
        tui_sessions_header_cost => ("费用", "Cost");
        tui_sessions_just_now => ("刚刚", "Just now");
        tui_sessions_resume_command => ("恢复命令", "Resume Command");
        tui_sessions_project_directory => ("项目目录", "Project Directory");
        tui_sessions_action_open => ("打开", "open");
        tui_sessions_action_unavailable => ("不可用", "unavailable");
        tui_sessions_no_session_selected => ("选择左侧会话查看详情。", "Select a session to view details.");
        tui_sessions_messages_loading => ("正在加载消息…", "Loading messages…");
        tui_sessions_messages_empty => ("此会话没有可显示的消息。", "No messages available for this session.");
        tui_sessions_messages_filtered_empty => ("当前消息页没有符合筛选的消息；PgUp/PgDn 可继续浏览历史。", "No matches on this message page; use PgUp/PgDn to browse history.");
        tui_sessions_messages_not_loaded => ("在左侧选择会话后加载消息。", "Select a session on the left to load messages.");
        tui_sessions_delete_confirm_title => ("删除会话", "Delete Session");
        tui_sessions_toast_source_missing => ("此会话缺少来源路径。", "This session has no source path.");
        tui_sessions_toast_action_unavailable => ("当前操作不可用。", "This action is not available.");
        tui_sessions_toast_terminal_launched => ("已打开终端恢复会话。", "Terminal launched for session resume.");
        tui_sessions_toast_resume_fallback => ("无法自动打开终端，已显示恢复命令", "Could not open a terminal; showing the resume command instead.");
        tui_sessions_toast_delete_finished => ("会话已删除。", "Session deleted.");
        skills_management => ("技能管理", "Skills Management");
        no_skills_installed => ("未安装任何 Skills。", "No skills installed.");
        skills_discover => ("🔎 发现/搜索 Skills", "🔎 Discover/Search Skills");
        skills_install => ("⬇️  安装 Skill", "⬇️  Install Skill");
        skills_uninstall => ("🗑️  卸载 Skill", "🗑️  Uninstall Skill");
        skills_toggle_for_app => ("✅ 启用/禁用（当前应用）", "✅ Enable/Disable (Current App)");
        skills_show_info => ("ℹ️  查看 Skill 信息", "ℹ️  Skill Info");
        skills_sync_now => ("🔄 同步 Skills 到本地", "🔄 Sync Skills to Live");
        skills_sync_method => ("🔗 同步方式（auto/symlink/copy）", "🔗 Sync Method (auto/symlink/copy)");
        skills_select_sync_method => ("选择同步方式：", "Select sync method:");
        skills_scan_unmanaged => ("🕵️  查找已有技能", "🕵️  Find Existing Skills");
        skills_import_from_apps => ("📥 导入已有技能", "📥 Import Existing Skills");
        skills_manage_repos => ("📦 管理技能仓库", "📦 Manage Skill Repos");
        skills_enter_query => ("输入搜索关键词（可选）：", "Enter search query (optional):");
        skills_enter_install_spec => ("输入技能目录，或完整标识（owner/name:directory）：", "Enter a skill directory, or a full key (owner/name:directory):");
        skills_select_skill => ("选择一个 Skill：", "Select a skill:");
        skills_no_unmanaged_found => ("未发现可导入的技能。所有技能已在 CC Switch 中统一管理。", "No skills to import found. All skills are already managed by CC Switch.");
        skills_select_unmanaged_to_import => ("选择要导入的技能：", "Select skills to import:");
        skills_repos_management => ("技能仓库管理", "Skill Repos");
        skills_repo_list => ("📋 查看仓库列表", "📋 List Repos");
        skills_repo_add => ("➕ 添加仓库", "➕ Add Repo");
        skills_repo_remove => ("➖ 移除仓库", "➖ Remove Repo");
        skills_repo_enter_spec => ("输入 GitHub 仓库（owner/name，可选 @branch）或完整 URL：", "Enter a GitHub repository (owner/name, optional @branch) or a full URL:");
        provider_management => ("🔌 供应商管理", "🔌 Provider Management");
        no_providers => ("未找到供应商。", "No providers found.");
        view_current_provider => ("📋 查看当前供应商详情", "📋 View Current Provider Details");
        switch_provider => ("🔄 切换供应商", "🔄 Switch Provider");
        add_provider => ("➕ 新增供应商", "➕ Add Provider");
        add_official_provider => ("添加官方供应商", "Add Official Provider");
        add_third_party_provider => ("添加第三方供应商", "Add Third-Party Provider");
        select_provider_add_mode => ("请选择供应商类型：", "Select provider type:");
        delete_provider => ("🗑️  删除供应商", "🗑️  Delete Provider");
        back_to_main => ("⬅️  返回主菜单", "⬅️  Back to Main Menu");
        choose_action => ("选择操作：", "Choose an action:");
        esc_to_go_back_help => ("Esc 返回上一步", "Esc to go back");
        select_filter_help => ("Esc 返回；输入可过滤", "Esc to go back; type to filter");
        current_provider_details => ("当前供应商详情", "Current Provider Details");
        only_one_provider => ("只有一个供应商，无法切换。", "Only one provider available. Cannot switch.");
        no_other_providers => ("没有其他供应商可切换。", "No other providers to switch to.");
        select_provider_to_switch => ("选择要切换到的供应商：", "Select provider to switch to:");
        restart_note => ("注意：请重启 CLI 客户端以应用更改。", "Note: Restart your CLI client to apply the changes.");
        no_deletable_providers => ("没有可删除的供应商（无法删除当前供应商）。", "No providers available for deletion (cannot delete current provider).");
        select_provider_to_delete => ("选择要删除的供应商：", "Select provider to delete:");
        cancelled => ("已取消。", "Cancelled.");
        selection_cancelled => ("已取消选择", "Selection cancelled");
        invalid_selection => ("选择无效", "Invalid selection");
        available_backups => ("可用备份", "Available Backups");
        no_backups_found => ("未找到备份。", "No backups found.");
        create_backup_first_hint => ("请先创建备份：cc-switch config backup", "Create a backup first: cc-switch config backup");
        select_backup_to_restore => ("选择要恢复的备份：", "Select backup to restore:");
        warning_title => ("警告：", "Warning:");
        config_restore_warning_replace => ("这将用所选备份替换你当前的配置。", "This will replace your current configuration with the selected backup.");
        config_restore_warning_pre_backup => ("系统会先创建一次当前状态的备份。", "A backup of the current state will be created first.");
        config_restore_confirm_prompt => ("确认继续恢复？", "Continue with restore?");
        provider_name_label => ("供应商名称：", "Provider Name:");
        provider_name_help => ("必填，用于显示的友好名称", "Required, friendly display name");
        provider_name_help_edit => ("必填，直接回车保持原值", "Required, press Enter to keep");
        provider_name_empty_error => ("供应商名称不能为空", "Provider name cannot be empty");
        website_url_label => ("官网 URL（可选）：", "Website URL (opt.):");
        website_url_help => ("供应商的网站地址，直接回车跳过", "Provider's website, press Enter to skip");
        website_url_help_edit => ("留空则不修改，直接回车跳过", "Leave blank to keep, Enter to skip");
        configure_optional_fields_prompt => ("配置可选字段（备注、排序索引）？", "Configure optional fields (notes, sort index)?");
        current_config_header => ("当前配置：", "Current Configuration:");
        modify_provider_config_prompt => ("修改供应商配置（API Key, Base URL 等）？", "Modify provider configuration (API Key, Base URL, etc.)?");
        modify_optional_fields_prompt => ("修改可选字段（备注、排序索引）？", "Modify optional fields (notes, sort index)?");
        current_provider_synced_warning => ("⚠ 此供应商当前已激活，修改已同步到 live 配置", "⚠ This provider is currently active, changes synced to live config");
        provider_name_prompt => ("供应商名称：", "Provider Name:");
        config_claude_header => ("配置 Claude 供应商：", "Configure Claude Provider:");
        api_key_label => ("API Key：", "API Key:");
        api_key_help => ("留空使用默认值", "Leave empty to use default");
        claude_auth_field_label => ("认证字段：", "Auth Field:");
        claude_auth_field_auth_token => ("ANTHROPIC_AUTH_TOKEN（默认）", "ANTHROPIC_AUTH_TOKEN (Default)");
        base_url_label => ("Base URL：", "Base URL:");
        base_url_empty_error => ("API 请求地址不能为空", "API URL cannot be empty");
        base_url_placeholder => ("如 https://api.anthropic.com", "e.g., https://api.anthropic.com");
        configure_model_names_prompt => ("配置模型名称？", "Configure model names?");
        model_default_label => ("默认模型：", "Default Model:");
        model_default_help => ("留空使用 Claude Code 默认模型", "Leave empty to use Claude Code default");
        model_haiku_label => ("Haiku 模型：", "Haiku Model:");
        model_haiku_placeholder => ("如 claude-3-5-haiku-20241022", "e.g., claude-3-5-haiku-20241022");
        model_sonnet_label => ("Sonnet 模型：", "Sonnet Model:");
        model_sonnet_placeholder => ("如 claude-3-5-sonnet-20241022", "e.g., claude-3-5-sonnet-20241022");
        model_opus_label => ("Opus 模型：", "Opus Model:");
        model_opus_placeholder => ("如 claude-3-opus-20240229", "e.g., claude-3-opus-20240229");
        model_fable_label => ("Fable 模型：", "Fable Model:");
        model_fable_placeholder => ("如 claude-fable-5", "e.g., claude-fable-5");
        model_subagent_label => ("Subagent 模型：", "Subagent Model:");
        model_subagent_placeholder => ("如 claude-haiku-4-5-20251001", "e.g., claude-haiku-4-5-20251001");
        config_codex_header => ("配置 Codex 供应商：", "Configure Codex Provider:");
        openai_api_key_label => ("OpenAI API Key：", "OpenAI API Key:");
        anthropic_api_key_label => ("Anthropic API Key：", "Anthropic API Key:");
        config_toml_label => ("配置内容 (TOML)：", "Config Content (TOML):");
        config_toml_help => ("按 Esc 后 Enter 提交", "Press Esc then Enter to submit");
        config_toml_placeholder => ("留空使用默认配置", "Leave empty to use default config");
        codex_auth_mode_info => ("⚠ 请选择 Codex 的鉴权方式（决定 API Key 从哪里读取）", "⚠ Choose how Codex authenticates (where the API key is read from)");
        codex_auth_mode_label => ("认证方式：", "Auth Mode:");
        codex_auth_mode_help => ("OpenAI 认证：使用 auth.json/凭据存储；环境变量：使用 env_key 指定的变量（未设置会报错）", "OpenAI auth uses auth.json/credential store; env var mode uses env_key (missing env var will error)");
        codex_auth_mode_openai => ("OpenAI 认证（推荐，无需环境变量）", "OpenAI auth (recommended, no env var)");
        codex_auth_mode_env_var => ("环境变量（env_key，需要手动 export）", "Environment variable (env_key, requires export)");
        codex_official_provider_tip => ("提示：官方供应商将使用 Codex 官方登录保存的凭证（codex login 可能会打开浏览器），无需填写 API Key", "Tip: Official provider uses Codex login credentials (`codex login` may open a browser); no API key required");
        codex_env_key_info => ("⚠ 环境变量模式：Codex 将从指定的环境变量读取 API Key", "⚠ Env var mode: Codex will read the API key from the specified environment variable");
        codex_env_key_label => ("环境变量名称：", "Environment Variable Name:");
        codex_env_key_help => ("Codex 将从此环境变量读取 API 密钥（默认: OPENAI_API_KEY）", "Codex will read API key from this env var (default: OPENAI_API_KEY)");
        codex_wire_api_label => ("API 格式：", "API Format:");
        codex_wire_api_help => ("chat = Chat Completions API (大多数第三方), responses = OpenAI Responses API", "chat = Chat Completions API (most providers), responses = OpenAI Responses API");
        codex_openai_auth_info => ("✓ OpenAI 认证模式：Codex 将使用 auth.json/系统凭据存储，无需设置 OPENAI_API_KEY 环境变量", "✓ OpenAI auth mode: Codex will use auth.json/credential store; no OPENAI_API_KEY env var required");
        use_current_config_prompt => ("使用当前配置？", "Use current configuration?");
        use_current_config_help => ("选择 No 将进入自定义输入模式", "Select No to enter custom input mode");
        input_toml_config => ("输入 TOML 配置（多行，输入空行结束）：", "Enter TOML config (multiple lines, empty line to finish):");
        direct_enter_to_finish => ("直接回车结束输入", "Press Enter to finish");
        current_config_label => ("当前配置：", "Current Config:");
        config_toml_header => ("Config.toml 配置：", "Config.toml Configuration:");
        config_gemini_header => ("配置 Gemini 供应商：", "Configure Gemini Provider:");
        config_openclaw_header => ("配置 OpenClaw 供应商：", "Configure OpenClaw Provider:");
        openclaw_api_protocol_label => ("API 协议：", "API Protocol:");
        openclaw_api_protocol_help => ("选择与供应商接口兼容的协议", "Select the protocol compatible with the provider API");
        openclaw_base_url_help => ("供应商 API 端点，留空则不写入", "Provider API endpoint; leave empty to omit it");
        openclaw_user_agent_prompt => ("发送默认 User-Agent？", "Send the default User-Agent?");
        openclaw_user_agent_help => ("启用后写入 headers.User-Agent；关闭后移除该请求头", "When enabled, writes headers.User-Agent; when disabled, removes it");
        openclaw_models_json_label => ("模型列表 JSON：", "Models JSON:");
        openclaw_models_json_help => ("输入非空 JSON 数组，例如 [{\"id\":\"gpt-4.1\",\"name\":\"GPT 4.1\"}]", "Enter a non-empty JSON array, for example [{\"id\":\"gpt-4.1\",\"name\":\"GPT 4.1\"}]");
        auth_type_label => ("认证类型：", "Auth Type:");
        auth_type_api_key => ("API Key", "API Key");
        auth_type_service_account => ("Service Account (ADC)", "Service Account (ADC)");
        gemini_api_key_label => ("Gemini API Key：", "Gemini API Key:");
        gemini_base_url_label => ("Base URL：", "Base URL:");
        gemini_base_url_help => ("留空使用官方 API", "Leave empty to use official API");
        gemini_base_url_placeholder => ("如 https://generativelanguage.googleapis.com", "e.g., https://generativelanguage.googleapis.com");
        adc_project_id_label => ("GCP Project ID：", "GCP Project ID:");
        adc_location_label => ("GCP Location：", "GCP Location:");
        adc_location_placeholder => ("如 us-central1", "e.g., us-central1");
        google_oauth_official => ("Google OAuth（官方）", "Google OAuth (Official)");
        packycode_api_key => ("PackyCode API Key", "PackyCode API Key");
        generic_api_key => ("通用 API Key", "Generic API Key");
        select_auth_method_help => ("选择 Gemini 的认证方式", "Select authentication method for Gemini");
        use_google_oauth_warning => ("使用 Google OAuth，将清空 API Key 配置", "Using Google OAuth, API Key config will be cleared");
        packycode_api_key_help => ("从 PackyCode 获取的 API Key", "API Key obtained from PackyCode");
        packycode_endpoint_help => ("PackyCode API 端点", "PackyCode API endpoint");
        generic_api_key_help => ("通用的 Gemini API Key", "Generic Gemini API Key");
        notes_label => ("备注：", "Notes:");
        notes_placeholder => ("可选的备注信息", "Optional notes");
        sort_index_label => ("排序索引：", "Sort Index:");
        sort_index_help => ("数字越小越靠前，留空使用创建时间排序", "Lower numbers appear first, leave empty to sort by creation time");
        sort_index_placeholder => ("如 1, 2, 3...", "e.g., 1, 2, 3...");
        invalid_sort_index => ("排序索引必须是有效的数字", "Sort index must be a valid number");
        optional_fields_config => ("可选字段配置：", "Optional Fields Configuration:");
        notes_example_placeholder => ("自定义供应商，用于测试", "Custom provider for testing");
        notes_help_edit => ("关于此供应商的额外说明，直接回车保持原值", "Additional notes about this provider, press Enter to keep current value");
        notes_help_new => ("关于此供应商的额外说明，直接回车跳过", "Additional notes about this provider, press Enter to skip");
        sort_index_help_edit => ("数字，用于控制显示顺序，直接回车保持原值", "Number for display order, press Enter to keep current value");
        sort_index_help_new => ("数字，用于控制显示顺序，直接回车跳过", "Number for display order, press Enter to skip");
        invalid_sort_index_number => ("排序索引必须是数字", "Sort index must be a number");
        provider_config_summary => ("=== 供应商配置摘要 ===", "=== Provider Configuration Summary ===");
        id_label => ("ID", "ID");
        website_label => ("官网", "Website");
        core_config_label => ("核心配置：", "Core Configuration:");
        model_label => ("模型", "Model");
        optional_fields_label => ("可选字段：", "Optional Fields:");
        notes_label_colon => ("备注", "Notes");
        sort_index_label_colon => ("排序索引", "Sort Index");
        id_label_colon => ("ID", "ID");
        url_label_colon => ("网址", "URL");
        api_url_label_colon => ("API 地址", "API URL");
        basic_info_header => ("基本信息", "Basic Info");
        name_display_label => ("名称", "Name");
        app_display_label => ("应用", "App");
        notes_display_label => ("备注", "Notes");
        sort_index_display_label => ("排序", "Sort Index");
        config_info_header => ("配置信息", "Configuration");
        api_key_display_label => ("API Key", "API Key");
        base_url_display_label => ("Base URL", "Base URL");
        model_config_header => ("模型配置", "Model Configuration");
        default_model_display => ("默认", "Default");
        haiku_model_display => ("Haiku", "Haiku");
        sonnet_model_display => ("Sonnet", "Sonnet");
        opus_model_display => ("Opus", "Opus");
        auth_type_display_label => ("认证", "Auth Type");
        project_id_display_label => ("项目 ID", "Project ID");
        location_display_label => ("位置", "Location");
        edit_provider_menu => ("➕ 编辑供应商", "➕ Edit Provider");
        no_editable_providers => ("没有可编辑的供应商", "No providers available for editing");
        select_provider_to_edit => ("选择要编辑的供应商：", "Select provider to edit:");
        choose_edit_mode => ("选择编辑模式：", "Choose edit mode:");
        select_config_file_to_edit => ("选择要编辑的配置文件：", "Select config file to edit:");
        provider_missing_auth_field => ("settings_config 中缺少 'auth' 字段", "Missing 'auth' field in settings_config");
        provider_missing_or_invalid_config_field => ("settings_config 中缺少或无效的 'config' 字段", "Missing or invalid 'config' field in settings_config");
        edit_mode_interactive => ("📝 交互式编辑 (分步提示)", "📝 Interactive editing (step-by-step prompts)");
        edit_mode_json_editor => ("✏️  JSON 编辑 (使用外部编辑器)", "✏️  JSON editing (use external editor)");
        cancel => ("❌ 取消", "❌ Cancel");
        opening_external_editor => ("正在打开外部编辑器...", "Opening external editor...");
        invalid_json_syntax => ("无效的 JSON 语法", "Invalid JSON syntax");
        invalid_provider_structure => ("无效的供应商结构", "Invalid provider structure");
        provider_id_cannot_be_changed => ("供应商 ID 不能被修改", "Provider ID cannot be changed");
        provider_id_empty_error => ("供应商 ID 不能为空", "Provider ID cannot be empty");
        retry_editing => ("是否重新编辑？", "Retry editing?");
        no_changes_detected => ("未检测到任何更改", "No changes detected");
        provider_summary => ("供应商信息摘要", "Provider Summary");
        confirm_save_changes => ("确认保存更改？", "Save changes?");
        editor_failed => ("编辑器失败", "Editor failed");
        invalid_selection_format => ("无效的选择格式", "Invalid selection format");
        basic_info_section_header => ("基本信息 / Basic Info", "Basic Info");
        name_label_with_colon => ("名称", "Name");
        app_label_with_colon => ("应用", "App");
        api_config_section_header => ("API 配置 / API Configuration", "API Configuration");
        model_config_section_header => ("模型配置 / Model Configuration", "Model Configuration");
        main_model_label_with_colon => ("主模型", "Main Model");
        updated_config_header => ("修改后配置：", "Updated Configuration:");
        edit_fields_instruction => ("逐个编辑字段（直接回车保留当前值）：\n", "Edit fields one by one (press Enter to keep current value):\n");
        mcp_management => ("🛠️  MCP 服务器管理", "🛠️  MCP Server Management");
        no_mcp_servers => ("未找到 MCP 服务器。", "No MCP servers found.");
        sync_all_servers => ("🔄 同步所有服务器", "🔄 Sync All Servers");
        synced_successfully => ("✓ 所有 MCP 服务器同步成功", "✓ All MCP servers synced successfully");
        prompts_management => ("💬 提示词管理", "💬 Prompt Management");
        no_prompts => ("未找到提示词预设。", "No prompt presets found.");
        switch_active_prompt => ("🔄 切换活动提示词", "🔄 Switch Active Prompt");
        no_prompts_available => ("没有可用的提示词。", "No prompts available.");
        select_prompt_to_activate => ("选择要激活的提示词：", "Select prompt to activate:");
        prompt_cleared_note => ("实时文件已清空", "Live prompt file has been cleared");
        prompt_synced_note => ("注意：提示词已同步到实时配置文件。", "Note: The prompt has been synced to the live configuration file.");
        current_configuration => ("👁️  当前配置", "👁️  Current Configuration");
        provider_label => ("供应商：", "Provider:");
        mcp_servers_label => ("MCP 服务器：", "MCP Servers:");
        tui_label_skills => ("技能:", "Skills:");
        prompts_label => ("提示词：", "Prompts:");
        total => ("总计", "Total");
        enabled => ("启用", "Enabled");
        disabled => ("禁用", "Disabled");
        active => ("活动", "Active");
        none => ("无", "None");
        settings_title => ("⚙️  设置", "⚙️  Settings");
        change_language => ("🌐 切换语言", "🌐 Change Language");
        current_language_label => ("当前语言", "Current Language");
        select_language => ("选择语言：", "Select language:");
        skip_claude_onboarding => ("🚫 跳过 Claude Code 初次安装确认", "🚫 Skip Claude Code onboarding confirmation");
        skip_claude_onboarding_label => ("跳过 Claude Code 初次安装确认", "Skip Claude Code onboarding confirmation");
        enable_claude_plugin_integration => ("🔌 接管 Claude Code for VSCode 插件", "🔌 Apply to Claude Code for VSCode");
        enable_claude_plugin_integration_label => ("接管 Claude Code for VSCode 插件", "Apply to Claude Code for VSCode");
        codex_unified_session_history_label => ("统一 Codex 会话历史", "Unified Codex session history");
        codex_preserve_official_auth_label => ("非接管切换时保留官方登录", "Keep official login for direct switches");
        codex_unified_session_history_description => ("开启后，官方订阅将以共享的 custom 供应商标识运行，官方与第三方会话出现在同一历史列表中，并可选择把现有官方会话一并迁入（迁移前自动备份）。关闭开关时可按备份恢复迁入的会话。注意：跨供应商继续旧会话时，对方后端可能无法解密会话中的 encrypted_content 推理内容，导致继续失败", "When enabled, the official subscription runs under the shared \"custom\" provider id so official and third-party sessions appear in one history list, optionally migrating existing official sessions in (backed up first). When turning it off, the migrated sessions can be restored from backup. Note: resuming an old session across providers may fail because its encrypted_content reasoning can only be decrypted by the backend that created it.");
        codex_unified_history_enable_message => ("开启后，官方订阅与第三方将共用同一个会话历史列表。注意：跨供应商继续旧会话时，可能因对方后端无法解密 encrypted_content 推理内容而失败。\n\n可选择同时把现有官方会话历史迁入共享列表（迁移前自动备份到 ~/.cc-switch/backups，关闭开关时可选择恢复）。", "When enabled, the official subscription and third-party providers share one session history list. Note: resuming an old session across providers may fail because its encrypted_content reasoning cannot be decrypted by another backend.\n\nYou can also migrate your existing official session history into the shared list (originals are backed up to ~/.cc-switch/backups first and can be restored when you turn this off).");
        codex_unified_history_migrate_and_enable_label => ("迁入并启用", "migrate and enable");
        codex_unified_history_disable_title => ("关闭统一会话历史", "Turn off unified session history");
        codex_unified_history_disable_message => ("关闭后，官方订阅与第三方将恢复各自独立的会话历史列表。开启期间产生的会话因无法区分来源，将留在第三方历史中，官方订阅将看不到它们。", "After turning this off, the official subscription and third-party providers return to separate history lists. Sessions created while it was on cannot be attributed to a provider, so they stay in the third-party history and the official subscription will not see them.");
        codex_unified_history_restore_backup_label => ("把开启时迁入的官方会话还原回官方历史（按备份精确还原）", "Restore the official sessions migrated at enable time back to the official history (exact restore from backup)");
        codex_unified_history_disable_confirm_label => ("关闭", "Turn off");
        select_application => ("选择应用程序：", "Select application:");
        press_enter => ("按 Enter 继续...", "Press Enter to continue...");
        error_prefix => ("错误", "Error");
        header_name => ("名称", "Name");
        header_category => ("类别", "Category");
        header_description => ("描述", "Description");
        config_management => ("⚙️  配置文件管理", "⚙️  Configuration Management");
        config_export => ("📤 导出配置", "📤 Export Config");
        config_import => ("📥 导入配置", "📥 Import Config");
        config_backup => ("💾 备份配置", "💾 Backup Config");
        config_restore => ("♻️  恢复配置", "♻️  Restore Config");
        config_validate => ("✓ 验证配置", "✓ Validate Config");
        config_common_snippet => ("🧩 通用配置片段", "🧩 Common Config Snippet");
        config_common_snippet_title => ("通用配置片段", "Common Config Snippet");
        config_common_snippet_none_set => ("未设置通用配置片段。", "No common config snippet is set.");
        config_common_snippet_require_json_or_file => ("请提供 --json 或 --file", "Please provide --json or --file");
        config_reset => ("🔄 重置配置", "🔄 Reset Config");
        config_show_full => ("👁️  查看完整配置", "👁️  Show Full Config");
        config_show_path => ("📍 显示配置路径", "📍 Show Config Path");
        enter_export_path => ("输入导出文件路径：", "Enter export file path:");
        enter_import_path => ("输入导入文件路径：", "Enter import file path:");
        enter_restore_path => ("输入备份文件路径：", "Enter backup file path:");
        confirm_import => ("确定要导入配置吗？这将覆盖当前配置。", "Are you sure you want to import? This will overwrite current configuration.");
        confirm_reset => ("确定要重置配置吗？这将删除所有自定义设置。", "Are you sure you want to reset? This will delete all custom settings.");
        common_config_snippet_not_object => ("通用配置必须是 JSON 对象（例如：{\"env\":{...}}）", "Common config must be a JSON object (e.g. {\"env\":{...}})");
        gemini_common_config_invalid_values => ("Gemini 通用配置中的值必须是字符串", "Gemini common config values must be strings");
        common_config_snippet_required => ("请先配置一个非空的通用配置片段", "Configure a non-empty common config snippet first");
        common_config_snippet_apply_now => ("现在应用到当前供应商（写入 live 配置）？", "Apply to current provider now (write live config)?");
        common_config_snippet_no_current_provider => ("当前未选择供应商，已保存通用配置片段。", "No current provider selected; common config snippet saved.");
        common_config_snippet_no_current_provider_after_clear => ("当前未选择供应商，已清除通用配置片段。", "No current provider selected; common config snippet cleared.");
        common_config_snippet_applied => ("✓ 已在适用时刷新 live 配置（请重启对应客户端）", "✓ Refreshed live config when applicable (restart the client)");
        common_config_snippet_apply_hint => ("提示：切换一次供应商即可重新写入 live 配置。", "Tip: switch provider once to re-write the live config.");
        common_config_snippet_extracted => ("已从当前编辑内容提取通用配置片段", "Extracted common config snippet from current edits");
        common_config_snippet_formatted => ("已格式化通用配置片段", "Formatted common config snippet");
        common_config_snippet_extract_empty => ("当前编辑内容没有可提取的通用配置", "No common config found in the current edits");
        tui_common_config_notice_title => ("关于通用配置", "About Common Config");
        common_config_snippet_apply_not_needed => ("当前配置已是最新，无需重新应用。", "The current live config is already up to date; nothing to apply.");
        confirm_restore => ("确定要从备份恢复配置吗？", "Are you sure you want to restore from backup?");
        config_valid => ("✓ 配置文件有效", "✓ Configuration is valid");
        config_reset_done => ("✓ 配置已重置为默认值", "✓ Configuration reset to defaults");
        mcp_delete_server => ("🗑️  删除服务器", "🗑️  Delete Server");
        mcp_enable_server => ("✅ 启用服务器", "✅ Enable Server");
        mcp_disable_server => ("❌ 禁用服务器", "❌ Disable Server");
        mcp_import_servers => ("📥 导入已有 MCP 服务器", "📥 Import Existing MCP Servers");
        mcp_validate_command => ("✓ 验证命令", "✓ Validate Command");
        select_server_to_delete => ("选择要删除的服务器：", "Select server to delete:");
        select_server_to_enable => ("选择要启用的服务器：", "Select server to enable:");
        select_server_to_disable => ("选择要禁用的服务器：", "Select server to disable:");
        select_apps_to_enable => ("选择要启用的应用：", "Select apps to enable for:");
        select_apps_to_disable => ("选择要禁用的应用：", "Select apps to disable for:");
        enter_command_to_validate => ("输入要验证的命令：", "Enter command to validate:");
        prompts_show_content => ("👁️  查看完整内容", "👁️  View Full Content");
        prompts_delete => ("🗑️  删除提示词", "🗑️  Delete Prompt");
        prompts_view_current => ("📋 查看当前提示词", "📋 View Current Prompt");
        select_prompt_to_view => ("选择要查看的提示词：", "Select prompt to view:");
        select_prompt_to_delete => ("选择要删除的提示词：", "Select prompt to delete:");
        no_active_prompt => ("当前没有激活的提示词。", "No active prompt.");
        cannot_delete_active => ("无法删除当前激活的提示词。", "Cannot delete the active prompt.");
        no_servers_to_delete => ("没有可删除的服务器。", "No servers to delete.");
        no_prompts_to_delete => ("没有可删除的提示词。", "No prompts to delete.");
        speedtest_endpoint => ("🚀 测试端点速度", "🚀 Speedtest endpoint");
        back => ("← 返回", "← Back");
        tui_settings_check_for_updates => ("检查更新", "Check for Updates");
        tui_update_checking_title => ("检查更新中", "Checking for Updates");
        tui_update_available_title => ("发现新版本", "Update Available");
        tui_update_downloading_title => ("正在更新", "Updating");
        tui_update_result_title => ("更新结果", "Update Result");
        tui_update_btn_update => ("更新", "Update");
        tui_update_btn_cancel => ("取消", "Cancel");
        tui_update_err_worker_unavailable => ("更新服务不可用", "Update worker unavailable");
        tui_update_err_check_first => ("请先检查更新", "Please check for updates first");
        tui_key_hide => ("隐藏", "hide");
        tui_key_show => ("显示", "show");
        tui_toast_provider_live_config_imported => ("已将当前 live 配置导入为供应商", "Imported the current live config as a provider");
        tui_toast_codex_live_config_imported => ("已将当前 Codex live 配置导入为供应商", "Imported the current Codex live config as a provider");
        tui_toast_no_live_config_imported => ("没有可导入的 live 供应商", "No live providers were imported");
    }

    i18n_fmt! {
        entity_added_success(entity_type: &str, name: &str) => ["✓ 成功添加{} '{}'", entity_type, name] | ["✓ Successfully added {} '{}'", entity_type, name];
        entity_updated_success(entity_type: &str, name: &str) => ["✓ 成功更新{} '{}'", entity_type, name] | ["✓ Successfully updated {} '{}'", entity_type, name];
        entity_deleted_success(entity_type: &str, name: &str) => ["✓ 成功删除{} '{}'", entity_type, name] | ["✓ Successfully deleted {} '{}'", entity_type, name];
        provider_duplicated_success(source_id: &str, duplicate_id: &str) => ["✓ 已复制供应商 '{}' 为 '{}'", source_id, duplicate_id] | ["✓ Duplicated provider '{}' as '{}'", source_id, duplicate_id];
        entity_not_found(entity_type: &str, id: &str) => ["{}不存在: {}", entity_type, id] | ["{} not found: {}", entity_type, id];
        confirm_create_entity(entity_type: &str) => ["\n确认创建此{}？", entity_type] | ["\nConfirm create this {}?", entity_type];
        confirm_update_entity(entity_type: &str) => ["\n确认更新此{}？", entity_type] | ["\nConfirm update this {}?", entity_type];
        confirm_delete_entity(entity_type: &str, name: &str) => ["\n确认删除{} '{}'？", entity_type, name] | ["\nConfirm delete {} '{}'?", entity_type, name];
        select_to_delete_entity(entity_type: &str) => ["选择要删除的{}：", entity_type] | ["Select {} to delete:", entity_type];
        no_entities_to_delete(entity_type: &str) => ["没有可删除的{}", entity_type] | ["No {} available for deletion", entity_type];
        main_menu_prompt(app: &str) => ["请选择操作 (当前: {})", app] | ["What would you like to do? (Current: {})", app];
        tui_toast_invalid_json(details: &str) => ["JSON 无效：{details}"] | ["Invalid JSON: {details}"];
        tui_error_invalid_config_structure(e: &str) => ["配置结构无效：{e}"] | ["Invalid config structure: {e}"];
        tui_latency_ms(ms: u128) => ["{ms} ms"] | ["{ms} ms"];
        tui_home_chart_last_updated(relative: &str) => ["最近更新 {relative}"] | ["Last updated: {relative}"];
        tui_home_chart_minutes_ago(minutes: u64) => ["{minutes} 分钟前"] | ["{minutes}m ago"];
        tui_home_chart_hours_ago(hours: u64) => ["{hours} 小时前"] | ["{hours}h ago"];
        tui_home_chart_days_ago(days: u64) => ["{days} 天前"] | ["{days}d ago"];
        tui_webdav_status_error_with_detail(detail: &str) => ["失败（{detail}）"] | ["Error ({detail})"];
        tui_proxy_dashboard_manual_routing_copy(app: &str) => ["手动路由：{app} 的流量会通过 cc-switch。"] | ["Manual routing only: traffic goes through cc-switch for {app}."];
        tui_proxy_dashboard_cta_start(app: &str) => ["按 P 启动托管代理，并让 {app} 走 cc-switch。"] | ["Press P to start the managed proxy and route {app} through cc-switch."];
        tui_proxy_dashboard_cta_stop(app: &str) => ["按 P 恢复 {app} 的 live 配置，并停止托管代理。"] | ["Press P to restore {app} to its live config and stop the managed proxy."];
        tui_proxy_dashboard_current_app_on(app: &str) => ["{app} 已接入代理"] | ["{app} active"];
        tui_proxy_dashboard_current_app_off(app: &str) => ["{app} 本地直连"] | ["{app} local"];
        tui_proxy_dashboard_unsupported_app(app: &str) => ["{app} 仅本地"] | ["{app} local only"];
        tui_proxy_dashboard_no_route_for_app(app: &str) => ["{app} 暂无路由"] | ["No route for {app} yet"];
        tui_proxy_dashboard_request_summary(total: u64, success_rate: f32) => ["{total} 总计 / {success_rate:.1}% 成功"] | ["{total} total / {success_rate:.1}% success"];
        tui_proxy_dashboard_token_summary(output: &str, input: &str) => ["{output} 下行 / {input} 上行"] | ["{output} out / {input} in"];
        tui_quota_resets_at(time: &str) => ["重置时间: {time}"] | ["reset: {time}"];
        tui_quota_resets_in(time: &str) => ["{time} 后重置"] | ["resets in {time}"];
        tui_override_header_invalid_name(name: &str) => ["Header \"{name}\" 的名称不是有效的 HTTP token"] | ["Header \"{name}\" name is not a valid HTTP token"];
        tui_override_header_non_string(name: &str) => ["Header \"{name}\" 的值必须是字符串"] | ["Header \"{name}\" value must be a string"];
        tui_override_header_control_chars(name: &str) => ["Header \"{name}\" 的值不能包含控制字符"] | ["Header \"{name}\" value must not contain control characters"];
        tui_override_header_duplicate(name: &str) => ["Header \"{name}\" 与另一个 Header 规范化后的名称重复"] | ["Header \"{name}\" duplicates another header after case normalization"];
        tui_override_header_protected(name: &str) => ["Header \"{name}\" 由本地代理管理，不能覆盖"] | ["Header \"{name}\" is managed by the local proxy and cannot be overridden"];
        tui_claude_quick_config_summary(enabled: usize, total: usize) => ["已启用 {}/{}", enabled, total] | ["{}/{} enabled", enabled, total];
        tui_codex_quick_config_summary(enabled: usize, total: usize) => ["已启用 {}/{}", enabled, total] | ["{}/{} enabled", enabled, total];
        tui_provider_config_count(in_config: usize, total: usize) => ["{in_config}/{total} 已添加"] | ["{in_config}/{total} in config"];
        tui_hermes_model_name_label(index: usize) => ["模型 {index} 显示名称"] | ["Model {index} Display Name"];
        tui_hermes_model_context_length_label(index: usize) => ["模型 {index} 上下文长度"] | ["Model {index} Context Length"];
        tui_hermes_memory_editor_title(label: &str) => ["编辑 {label}"] | ["Edit {label}"];
        tui_hermes_memory_saved(label: &str) => ["已保存 {label}"] | ["Saved {label}"];
        tui_hermes_memory_directory_open_failed(detail: &str) => ["打开记忆目录失败: {detail}"] | ["Failed to open memory directory: {detail}"];
        tui_claude_model_config_summary(configured_count: usize) => ["已配置 {configured_count}/5"] | ["Configured {configured_count}/5"];
        tui_claude_model_fill_all_message(source_label: &str) => ["将「{}」的值填充到所有 Claude 模型字段？\n现有值将被覆盖。", source_label] | ["Fill all Claude model fields from \"{}\"?\nExisting values will be overwritten.", source_label];
        tui_model_fetch_error_hint(err: &str) => ["获取失败: {}", err] | ["Fetch failed: {}", err];
        tui_provider_edit_title(name: &str) => ["编辑供应商: {name}"] | ["Edit Provider: {name}"];
        tui_sessions_searching(query: &str) => ["搜索中: \"{query}\"..."] | ["Searching: \"{query}\"..."];
        tui_prompts_summary(count: usize, active: &str) => ["{count} 个提示词 · 当前: {active}"] | ["{count} prompts · active: {active}"];
        tui_view_config_app(app: &str) => ["应用: {}", app] | ["App: {}", app];
        tui_view_config_provider(provider: &str) => ["供应商: {}", provider] | ["Provider: {}", provider];
        tui_view_config_api_url(url: &str) => ["API URL: {}", url] | ["API URL: {}", url];
        tui_view_config_mcp_servers(enabled: usize, total: usize) => ["MCP 服务器: {} 启用 / {} 总数", enabled, total] | ["MCP servers: {} enabled / {} total", enabled, total];
        tui_view_config_prompts(active: &str) => ["提示词: {}", active] | ["Prompts: {}", active];
        tui_view_config_config_file(path: &str) => ["配置文件: {}", path] | ["Config file: {}", path];
        tui_toast_theme_changed(mode_name: &str) => ["主题已切换为{mode_name}"] | ["Theme set to {mode_name}"];
        tui_toast_icons_changed(mode_name: &str) => ["图标已切换为{mode_name}"] | ["Icons set to {mode_name}"];
        tui_managed_accounts_summary_loaded(count: usize, default_account: &str) => ["ChatGPT · {} · 默认: {default_account}", tui_managed_accounts_count(count)] | ["ChatGPT · {} · default: {default_account}", tui_managed_accounts_count(count)];
        tui_managed_accounts_user_code(code: &str) => ["用户代码: {code}"] | ["User code: {code}"];
        tui_managed_accounts_verification_url(url: &str) => ["验证地址: {url}"] | ["Verification URL: {url}"];
        tui_toast_pi_config_dir_import_failed(err: &str) => ["Pi 配置目录已保存，但导入原生供应商失败: {err}"] | ["Pi config directory saved, but native provider import failed: {err}"];
        tui_toast_openclaw_config_dir_sync_failed(err: &str) => ["OpenClaw 配置目录已保存，但同步 live 配置失败: {err}"] | ["OpenClaw config directory saved, but live sync failed: {err}"];
        tui_toast_visible_apps_mode_saved(mode: &str) => ["可见应用模式已设为{mode}。"] | ["Visible apps mode set to {mode}."];
        tui_toast_visible_apps_auto_updated(apps: &str) => ["已更新可见应用：{apps}"] | ["Visible apps updated: {apps}"];
        tui_toast_visible_apps_manual_hidden_installed(app: &str) => ["{app} 已安装但被隐藏。可在设置 > 可见应用中启用。"] | ["Installed but hidden: {app}. Enable them in Settings > Visible Apps."];
        tui_confirm_uninstall_skill_message(name: &str, directory: &str) => ["确认卸载 '{name}'（{directory}）？"] | ["Uninstall '{name}' ({directory})?"];
        tui_skills_installed_summary(installed: usize, enabled: usize, app: &str) => ["已安装: {installed} 当前应用({app})已启用: {enabled}"] | ["Installed: {installed} Enabled for {app}: {enabled}"];
        tui_skills_installed_counts(claude: usize, codex: usize, gemini: usize, opencode: usize, hermes: usize, pi: usize, agy: usize) => ["Claude: {claude}  Codex: {codex}  Gemini: {gemini}  OpenCode: {opencode}  Hermes: {hermes}  Pi: {pi}  Agy: {agy}"] | ["Claude: {claude}  Codex: {codex}  Gemini: {gemini}  OpenCode: {opencode}  Hermes: {hermes}  Pi: {pi}  Agy: {agy}"];
        tui_skills_updates_available(count: usize) => ["{count} 个可更新"] | ["{count} update(s)"];
        tui_mcp_server_counts(claude: usize, codex: usize, gemini: usize, opencode: usize, hermes: usize, agy: usize) => ["已安装 · Claude: {claude}  Codex: {codex}  Gemini: {gemini}  OpenCode: {opencode}  Hermes: {hermes}  Agy: {agy}"] | ["Installed · Claude: {claude}  Codex: {codex}  Gemini: {gemini}  OpenCode: {opencode}  Hermes: {hermes}  Agy: {agy}"];
        tui_toast_s3_request_failed(error: &str) => ["无法启动 S3 操作：{error}"] | ["Could not start the S3 operation: {error}"];
        tui_toast_s3_action_failed(action: &str, error: &str) => ["{action}失败：{error}"] | ["{action} failed: {error}"];
        tui_openclaw_tools_unsupported_profile_description(value: &str) => ["当前 tools.profile 的值“{value}”不在 OpenClaw 支持列表内。在你手动选择新值之前，它会被保留。"] | ["The current tools.profile value '{value}' is not in the supported OpenClaw list. It will be preserved until you choose a new value."];
        tui_toast_openclaw_tools_save_failed_detail(err: &str) => ["保存工具权限失败: {err}"] | ["Failed to save tool permissions: {err}"];
        tui_openclaw_agents_not_in_list(value: &str) => ["{value} (供应商未配置)"] | ["{value} (not configured)"];
        tui_openclaw_agents_preserved_non_standard_value(value: &str) => ["{value}（已保留的非标准值）"] | ["{value} (preserved non-standard value)"];
        tui_toast_openclaw_agents_save_failed_detail(err: &str) => ["保存 Agents 配置失败: {err}"] | ["Failed to save agents config: {err}"];
        tui_toast_openclaw_config_saved(section: &str) => ["已保存 {section}"] | ["Saved {section}"];
        tui_openclaw_workspace_editor_title(filename: &str) => ["编辑 Workspace 文件: {filename}"] | ["Edit Workspace File: {filename}"];
        tui_openclaw_workspace_saved(filename: &str) => ["已保存 Workspace 文件: {filename}"] | ["Saved workspace file: {filename}"];
        tui_openclaw_workspace_open_failed(filename: &str, detail: &str) => ["打开 Workspace 文件失败 {filename}: {detail}"] | ["Failed to open workspace file {filename}: {detail}"];
        tui_openclaw_workspace_save_failed(filename: &str, detail: &str) => ["保存 Workspace 文件失败 {filename}: {detail}"] | ["Failed to save workspace file {filename}: {detail}"];
        tui_openclaw_workspace_refresh_failed(detail: &str) => ["刷新 Workspace 状态失败: {detail}"] | ["Failed to refresh workspace state: {detail}"];
        tui_openclaw_workspace_directory_open_failed(detail: &str) => ["打开 Workspace 目录失败: {detail}"] | ["Failed to open workspace directory: {detail}"];
        tui_openclaw_daily_memory_editor_title(filename: &str) => ["编辑 Daily Memory: {filename}"] | ["Edit Daily Memory: {filename}"];
        tui_openclaw_daily_memory_saved(filename: &str) => ["已保存 Daily Memory: {filename}"] | ["Saved daily memory: {filename}"];
        tui_openclaw_daily_memory_open_failed(filename: &str, detail: &str) => ["打开 Daily Memory 失败 {filename}: {detail}"] | ["Failed to open daily memory {filename}: {detail}"];
        tui_openclaw_daily_memory_save_failed(filename: &str, detail: &str) => ["保存 Daily Memory 失败 {filename}: {detail}"] | ["Failed to save daily memory {filename}: {detail}"];
        tui_openclaw_daily_memory_deleted(filename: &str) => ["已删除 Daily Memory: {filename}"] | ["Deleted daily memory: {filename}"];
        tui_openclaw_daily_memory_delete_failed(filename: &str, detail: &str) => ["删除 Daily Memory 失败 {filename}: {detail}"] | ["Failed to delete daily memory {filename}: {detail}"];
        tui_openclaw_daily_memory_search_failed(detail: &str) => ["搜索 Daily Memory 失败: {detail}"] | ["Failed to search daily memory: {detail}"];
        tui_openclaw_daily_memory_refresh_failed(detail: &str) => ["刷新 Daily Memory 列表失败: {detail}"] | ["Failed to refresh daily memory list: {detail}"];
        tui_openclaw_daily_memory_delete_message(filename: &str) => ["确认删除 {filename}？"] | ["Delete {filename}?"];
        tui_openclaw_memory_directory_open_failed(detail: &str) => ["打开 Memory 目录失败: {detail}"] | ["Failed to open memory directory: {detail}"];
        tui_speedtest_running(url: &str) => ["正在测速: {}", url] | ["Running: {}", url];
        tui_speedtest_title_with_url(url: &str) => ["测速: {}", url] | ["Speedtest: {}", url];
        tui_stream_check_running(provider_name: &str) => ["正在检查: {}", provider_name] | ["Checking: {}", provider_name];
        tui_stream_check_title_with_provider(provider_name: &str) => ["健康检查: {}", provider_name] | ["Stream Check: {}", provider_name];
        tui_toast_provider_added_to_app_config(app: &str) => ["已将该供应商添加到当前 {app} 配置。"] | ["Provider added to the current {app} config."];
        tui_toast_provider_removed_from_app_config(app: &str) => ["已从当前 {app} 配置中移除该供应商。"] | ["Provider removed from the current {app} config."];
        tui_toast_provider_set_as_default(model: &str) => ["已设为默认模型: {}", model] | ["Set default model: {}", model];
        tui_toast_provider_enabled(provider: &str) => ["已启用供应商: {}", provider] | ["Provider enabled: {}", provider];
        tui_temp_launch_failed(message: &str) => ["临时启动失败: {}", message] | ["Temporary launch failed: {}", message];
        tui_confirm_delete_provider_message(name: &str, id: &str) => ["确定删除供应商 '{}' ({})？", name, id] | ["Delete provider '{}' ({})?", name, id];
        tui_confirm_copy_provider_message(name: &str, id: &str) => ["确定复制供应商 '{}' ({})？", name, id] | ["Duplicate(copy) provider '{}' ({})?", name, id];
        tui_confirm_remove_provider_message(name: &str) => ["确定要从配置中移除供应商 \"{name}\" 吗？\n\n移除后该供应商将不再生效，但配置数据会保留在 CC Switch 中，您可以随时重新添加。"] | ["Are you sure you want to remove provider \"{name}\" from the configuration?\n\nAfter removal, this provider will no longer be active, but the configuration data will be retained in CC Switch. You can re-add it at any time."];
        tui_mcp_edit_title(name: &str) => ["编辑 MCP 服务器: {}", name] | ["Edit MCP Server: {}", name];
        tui_mcp_apps_title(name: &str) => ["选择 MCP 应用: {}", name] | ["Select MCP Apps: {}", name];
        tui_skill_apps_title(name: &str) => ["选择 Skill 应用: {}", name] | ["Select Skill Apps: {}", name];
        tui_confirm_delete_mcp_message(name: &str, id: &str) => ["确定删除 MCP 服务器 '{}' ({})？", name, id] | ["Delete MCP server '{}' ({})?", name, id];
        tui_prompt_title(name: &str) => ["提示词: {}", name] | ["Prompt: {}", name];
        tui_confirm_delete_prompt_message(name: &str, id: &str) => ["确定删除提示词 '{}' ({})？", name, id] | ["Delete prompt '{}' ({})?", name, id];
        tui_confirm_import_prompt_message(filename: &str) => ["当前提示词列表为空，检测到已有 {filename}。是否把它作为新提示词打开编辑？"] | ["The prompt list is empty and {filename} already exists. Open it as a new editable prompt?"];
        tui_prompt_imported_description(filename: &str) => ["从现有 {filename} 预填"] | ["Prefilled from existing {filename}"];
        tui_toast_prompt_not_found(id: &str) => ["未找到提示词：{}", id] | ["Prompt not found: {}", id];
        tui_config_paths_config_file(path: &str) => ["配置文件: {}", path] | ["Config file: {}", path];
        tui_config_paths_config_dir(path: &str) => ["配置目录: {}", path] | ["Config dir: {}", path];
        tui_error_failed_to_read_config(e: &str) => ["读取配置失败: {e}"] | ["Failed to read config: {e}"];
        tui_error_failed_to_read(e: &str) => ["读取失败: {e}"] | ["Failed to read: {e}"];
        tui_common_snippet_title(app: &str) => ["通用片段 ({})", app] | ["Common Snippet ({})", app];
        tui_confirm_import_message(path: &str) => ["确认从 '{}' 导入？", path] | ["Import from '{}'?", path];
        tui_toast_mcp_env_duplicate_key(key: &str) => ["环境变量 Key '{}' 已存在。", key] | ["Env key '{key}' already exists."];
        tui_toast_mcp_header_duplicate_key(key: &str) => ["Header '{}' 已存在。", key] | ["Header '{key}' already exists."];
        tui_confirm_restore_backup_message(name: &str) => ["确认从备份 '{}' 恢复？", name] | ["Restore from backup '{}'?", name];
        tui_toast_codex_usage_rebuild_queued_failed(error: &str) => ["无法开始 Codex 用量重建：{error}"] | ["Failed to start Codex usage rebuild: {error}"];
        tui_toast_codex_usage_rebuilt(imported: u32, errors: usize, suspected: u32, deferred: u32) => ["Codex 用量重建完成：导入 {imported} 条，错误 {errors}，疑似重复 {suspected}，暂缓文件 {deferred}"] | ["Codex usage rebuilt: {imported} imported, {errors} errors, {suspected} suspected duplicates, {deferred} deferred files"];
        tui_toast_codex_usage_rebuild_failed(error: &str) => ["Codex 用量重建失败：{error}"] | ["Codex usage rebuild failed: {error}"];
        tui_stream_check_line_provider(provider_name: &str) => ["供应商: {provider_name}"] | ["Provider: {provider_name}"];
        tui_stream_check_line_status(status: &str) => ["状态: {status}"] | ["Status: {status}"];
        tui_stream_check_line_response_time(response_time: &str) => ["耗时: {response_time}"] | ["Time: {response_time}"];
        tui_stream_check_line_http_status(status: &str) => ["HTTP: {status}"] | ["HTTP: {status}"];
        tui_stream_check_line_model(model: &str) => ["模型: {model}"] | ["Model: {model}"];
        tui_stream_check_line_retries(retries: &str) => ["重试: {retries}"] | ["Retries: {retries}"];
        tui_stream_check_line_message(message: &str) => ["信息: {message}"] | ["Message: {message}"];
        tui_speedtest_line_latency(latency: &str) => ["延迟: {latency}"] | ["Latency: {latency}"];
        tui_speedtest_line_status(status: &str) => ["状态: {status}"] | ["Status: {status}"];
        tui_speedtest_line_error(err: &str) => ["错误: {err}"] | ["Error: {err}"];
        tui_toast_speedtest_failed(err: &str) => ["测速失败: {err}"] | ["Speedtest failed: {err}"];
        tui_toast_speedtest_unavailable(err: &str) => ["测速不可用: {err}"] | ["Speedtest unavailable: {err}"];
        tui_toast_local_env_check_unavailable(err: &str) => ["本地环境检查不可用: {err}"] | ["Local environment check unavailable: {err}"];
        tui_toast_local_env_check_request_failed(err: &str) => ["本地环境检查刷新请求失败: {err}"] | ["Failed to enqueue local environment check: {err}"];
        tui_toast_speedtest_request_failed(err: &str) => ["测速请求失败: {err}"] | ["Failed to enqueue speedtest: {err}"];
        tui_toast_stream_check_failed(err: &str) => ["健康检查失败: {err}"] | ["Stream check failed: {err}"];
        tui_toast_stream_check_unavailable(err: &str) => ["健康检查不可用: {err}"] | ["Stream check unavailable: {err}"];
        tui_toast_stream_check_request_failed(err: &str) => ["健康检查请求失败: {err}"] | ["Failed to enqueue stream check: {err}"];
        tui_toast_quota_worker_unavailable(err: &str) => ["额度查询后台任务不可用: {err}"] | ["Quota worker unavailable: {err}"];
        tui_toast_quota_refresh_started(provider: &str) => ["正在刷新额度: {provider}"] | ["Refreshing quota: {provider}"];
        tui_toast_quota_refresh_finished(provider: &str) => ["额度已刷新: {provider}"] | ["Quota refreshed: {provider}"];
        tui_toast_quota_refresh_failed(err: &str) => ["额度刷新失败: {err}"] | ["Quota refresh failed: {err}"];
        tui_toast_skills_worker_unavailable(err: &str) => ["Skills 后台任务不可用: {err}"] | ["Skills worker unavailable: {err}"];
        tui_toast_webdav_worker_unavailable(err: &str) => ["WebDAV 后台任务不可用: {err}"] | ["WebDAV worker unavailable: {err}"];
        tui_toast_model_fetch_worker_unavailable(err: &str) => ["模型获取后台任务不可用: {err}"] | ["Model fetch worker unavailable: {err}"];
        tui_toast_managed_auth_worker_unavailable(err: &str) => ["托管账号后台任务不可用: {err}"] | ["Managed accounts worker unavailable: {err}"];
        tui_toast_managed_auth_request_failed(err: &str) => ["托管账号请求发送失败: {err}"] | ["Managed accounts request failed: {err}"];
        tui_toast_managed_auth_refresh_failed(err: &str) => ["刷新托管账号失败: {err}"] | ["Failed to refresh managed accounts: {err}"];
        tui_toast_managed_auth_login_in_progress(code: &str, url: &str) => ["ChatGPT 登录中\n代码: {code}\n验证地址: {url}\n按 Esc 取消"] | ["ChatGPT login in progress\nCode: {code}\nVerification URL: {url}\nPress Esc to cancel"];
        tui_toast_managed_auth_login_failed(err: &str) => ["ChatGPT 登录失败: {err}"] | ["ChatGPT login failed: {err}"];
        tui_toast_managed_auth_login_finished(login: &str) => ["ChatGPT 登录完成: {login}"] | ["ChatGPT login finished: {login}"];
        tui_toast_managed_auth_default_failed(err: &str) => ["设置默认账号失败: {err}"] | ["Failed to set default account: {err}"];
        tui_toast_managed_auth_remove_failed(err: &str) => ["移除账号失败: {err}"] | ["Failed to remove account: {err}"];
        tui_toast_skills_discover_finished(count: usize) => ["发现完成：{count} 个结果。"] | ["Discover finished: {count} result(s)."];
        tui_toast_skills_discover_failed(err: &str) => ["发现失败: {err}"] | ["Discover failed: {err}"];
        tui_toast_skill_installed(directory: &str) => ["已安装: {directory}"] | ["Installed: {directory}"];
        tui_toast_skill_install_failed(spec: &str, err: &str) => ["安装失败（{spec}）: {err}"] | ["Install failed ({spec}): {err}"];
        tui_toast_skills_update_check_failed(err: &str) => ["更新检查失败: {err}"] | ["Update check failed: {err}"];
        tui_toast_skills_update_failed(err: &str) => ["Skill 更新失败: {err}"] | ["Skill update failed: {err}"];
        tui_toast_skill_uninstalled(directory: &str) => ["已卸载: {directory}"] | ["Uninstalled: {directory}"];
        tui_toast_skills_sync_method_set(method: &str) => ["同步方式已设置为: {method}"] | ["Sync method set to: {method}"];
        tui_toast_skills_storage_location_set(location: &str, migrated: usize, skipped: usize) => ["技能存储位置已切换为 {location}：迁移 {migrated} 个，跳过 {skipped} 个。"] | ["Skill storage set to {location}: {migrated} moved, {skipped} skipped."];
        tui_toast_skills_storage_location_partial(location: &str, migrated: usize, skipped: usize, failed: usize) => ["技能存储已切换为 {location}：迁移 {migrated} 个，跳过 {skipped} 个，失败 {failed} 个。"] | ["Skill storage set to {location}: {migrated} moved, {skipped} skipped, {failed} failed."];
        tui_toast_claude_plugin_sync_failed(err: &str) => ["同步 Claude Code for VSCode 插件失败: {err}"] | ["Failed to sync Claude Code for VSCode integration: {err}"];
        tui_toast_codex_history_restore_completed(files: usize, rows: usize) => ["已按备份还原官方会话历史（{files} 个会话文件、{rows} 条索引记录）"] | ["Official session history restored from backup ({files} session files, {rows} index rows)"];
        tui_toast_codex_history_worker_unavailable(err: &str) => ["Codex 会话历史后台服务不可用: {err}"] | ["Codex session history worker unavailable: {err}"];
        tui_toast_codex_history_request_failed(err: &str) => ["提交 Codex 会话历史设置失败: {err}"] | ["Failed to submit Codex session history setting: {err}"];
        tui_toast_unmanaged_scanned(count: usize) => ["扫描完成：发现 {count} 个可导入技能。"] | ["Scan finished: found {count} skill(s) available to import."];
        tui_toast_unmanaged_imported(count: usize) => ["已导入 {count} 个技能。"] | ["Imported {count} skill(s)."];
        tui_toast_mcp_imported(count: usize) => ["已导入 {count} 个 MCP 服务器。"] | ["Imported {count} MCP server(s)."];
        tui_toast_live_sync_skipped_uninitialized(app: &str) => ["未检测到 {app} 客户端本地配置，已跳过写入 live 文件；先运行一次 {app} 初始化后再试。"] | ["Live sync skipped: {app} client not initialized; run it once to initialize, then retry."];
        tui_toast_exported_to(path: &str) => ["已导出到 {}", path] | ["Exported to {}", path];
        tui_error_import_file_not_found(path: &str) => ["导入文件不存在: {}", path] | ["Import file not found: {}", path];
        tui_toast_imported_with_backup(backup_id: &str) => ["已导入（备份: {backup_id}）"] | ["Imported (backup: {backup_id})"];
        tui_toast_backup_created(id: &str) => ["备份已创建: {id}"] | ["Backup created: {id}"];
        tui_toast_restored_with_pre_backup(pre_backup: &str) => ["已恢复（恢复前备份: {pre_backup}）"] | ["Restored (pre-backup: {pre_backup})"];
        tui_toast_proxy_worker_unavailable(err: &str) => ["代理任务不可用：{err}"] | ["Proxy worker unavailable: {err}"];
        tui_toast_proxy_request_failed(err: &str) => ["代理请求发送失败：{err}"] | ["Proxy request failed: {err}"];
        tui_toast_webdav_request_failed(err: &str) => ["WebDAV 请求提交失败: {err}"] | ["Failed to enqueue WebDAV request: {err}"];
        tui_toast_webdav_action_failed(action: &str, err: &str) => ["{action} 失败: {err}"] | ["{action} failed: {err}"];
        tui_toast_webdav_quick_setup_failed(err: &str) => ["坚果云一键配置已保存，但连接检查失败: {err}"] | ["Jianguoyun quick setup was saved, but connection check failed: {err}"];
        tui_config_validation_provider_count(app: &str, count: usize) => ["{app} 供应商: {count}"] | ["{app} providers: {count}"];
        tui_config_validation_mcp_servers(count: usize) => ["MCP 服务器: {count}"] | ["MCP servers: {count}"];
        tui_toast_config_reset_with_backup(backup_id: &str) => ["配置已重置（备份: {backup_id}）"] | ["Config reset (backup: {backup_id})"];
        tui_sessions_scope_summary(provider: &str, project: &str, status: &str) => ["范围 {provider} · {project} · {status}"] | ["Scope {provider} · {project} · {status}"];
        tui_pagination_range(page: usize, start: usize, end: usize, total: usize) => ["第 {page} 页 · {start}–{end} / {total}"] | ["Page {page} · {start}–{end} of {total}"];
        tui_pagination_range_compact(page: usize, start: usize, end: usize, total: usize) => ["{page} 页 · {start}–{end}/{total}"] | ["P{page} · {start}–{end}/{total}"];
        tui_pagination_loading_page(page: usize) => ["正在加载第 {page} 页…"] | ["Loading page {page}…"];
        tui_pagination_end(total: usize) => ["已到末尾 · 共 {total} 条"] | ["End of list · {total} total"];
        tui_sessions_minutes_ago(count: i64) => ["{count} 分钟前"] | ["{count} min ago"];
        tui_sessions_hours_ago(count: i64) => ["{count} 小时前"] | ["{count} hr ago"];
        tui_sessions_delete_confirm_message(title: &str) => ["确认删除本地会话“{title}”？此操作不可撤销。"] | ["Delete local session \"{title}\"? This cannot be undone."];
        tui_sessions_message_detail_title(role: &str) => ["消息 · {}", tui_sessions_role_label(role)] | ["Message · {}", tui_sessions_role_label(role)];
        tui_sessions_toast_worker_unavailable(err: &str) => ["会话后台任务不可用：{err}"] | ["Sessions worker unavailable: {err}"];
        tui_sessions_toast_refresh_failed(err: &str) => ["会话扫描失败：{err}"] | ["Session scan failed: {err}"];
        tui_sessions_toast_messages_failed(err: &str) => ["消息加载失败：{err}"] | ["Message load failed: {err}"];
        tui_sessions_toast_delete_failed(err: &str) => ["会话删除失败：{err}"] | ["Session delete failed: {err}"];
        skills_current_sync_method(method: &str) => ["当前同步方式：{method}"] | ["Current sync method: {method}"];
        skills_current_app_note(app: &str) => ["提示：启用/禁用将作用于当前应用（{app}）。"] | ["Note: Enable/Disable applies to the current app ({app})."];
        skills_confirm_install(name: &str, app: &str) => ["确认安装 '{name}' 并启用到 {app}？"] | ["Install '{name}' and enable for {app}?"];
        skills_confirm_uninstall(name: &str) => ["确认卸载 '{name}'？"] | ["Uninstall '{name}'?"];
        switched_to_provider(id: &str) => ["✓ 已切换到供应商 '{}'", id] | ["✓ Switched to provider '{}'", id];
        provider_added_to_app_config(id: &str, app: &str) => ["✓ 已将供应商 '{}' 添加到 {} 配置", id, app] | ["✓ Added provider '{}' to {} config", id, app];
        live_sync_skipped_uninitialized_warning(app: &str) => ["⚠ 未检测到 {app} 客户端本地配置，已跳过写入 live 文件；先运行一次 {app} 初始化后再试。"] | ["⚠ Live sync skipped: {app} client not initialized; run it once to initialize, then retry."];
        confirm_delete(id: &str) => ["确定要删除供应商 '{}' 吗？", id] | ["Are you sure you want to delete provider '{}'?", id];
        found_backups(count: usize) => ["找到 {} 个备份：", count] | ["Found {} backup(s):", count];
        deleted_provider(id: &str) => ["✓ 已删除供应商 '{}'", id] | ["✓ Deleted provider '{}'", id];
        app_config_not_found(app: &str) => ["应用 {} 配置不存在", app] | ["Application {} configuration not found", app];
        provider_not_found(id: &str) => ["供应商不存在: {}", id] | ["Provider not found: {}", id];
        generated_id(id: &str) => ["生成的 ID: {}", id] | ["Generated ID: {}", id];
        input_failed_error(err: &str) => ["输入失败: {}", err] | ["Input failed: {}", err];
        codex_env_reminder(env_key: &str) => ["⚠ 请确保已设置环境变量 {} 并包含您的 API 密钥\n 例如: export {}=\"your-api-key\"", env_key, env_key] | ["⚠ Make sure to set the {} environment variable with your API key\n Example: export {}=\"your-api-key\"", env_key, env_key];
        openclaw_models_invalid_schema_error(err: &str) => ["OpenClaw 模型列表格式无效: {err}"] | ["OpenClaw models schema is invalid: {err}"];
        config_toml_lines(count: usize) => ["Config (TOML): {} 行", count] | ["Config (TOML): {} lines", count];
        generated_id_message(id: &str) => ["生成的 ID: {}", id] | ["Generated ID: {}", id];
        activated_prompt(id: &str) => ["✓ 已激活提示词 '{}'", id] | ["✓ Activated prompt '{}'", id];
        deactivated_prompt(id: &str) => ["✓ 已取消激活提示词 '{}'", id] | ["✓ Deactivated prompt '{}'", id];
        claude_plugin_sync_failed_warning(err: &str) => ["⚠ Claude Code for VSCode 插件联动失败: {err}"] | ["⚠ Claude Code for VSCode integration failed: {err}"];
        switched_to_app(app: &str) => ["✓ 已切换到 {}", app] | ["✓ Switched to {}", app];
        config_common_snippet_set_for_app(app: &str) => ["✓ 已为应用 '{}' 设置通用配置片段", app] | ["✓ Common config snippet set for app '{}'", app];
        common_config_snippet_invalid_json(err: &str) => ["JSON 无效：{err}"] | ["Invalid JSON: {err}"];
        common_config_snippet_invalid_toml(err: &str) => ["TOML 无效：{err}"] | ["Invalid TOML: {err}"];
        failed_to_serialize_json(err: &str) => ["序列化 JSON 失败：{err}"] | ["Failed to serialize JSON: {err}"];
        gemini_common_config_invalid_keys(keys: &str) => ["Gemini 通用配置包含不可共享的键：{keys}"] | ["Gemini common config contains keys that cannot be shared: {keys}"];
        exported_to(path: &str) => ["✓ 已导出到 '{}'", path] | ["✓ Exported to '{}'", path];
        imported_from(path: &str) => ["✓ 已从 '{}' 导入", path] | ["✓ Imported from '{}'", path];
        backup_created(id: &str) => ["✓ 已创建备份，ID: {}", id] | ["✓ Backup created, ID: {}", id];
        restored_from(path: &str) => ["✓ 已从 '{}' 恢复", path] | ["✓ Restored from '{}'", path];
        file_overwrite_confirm(path: &str) => ["文件 '{}' 已存在，是否覆盖？", path] | ["File '{}' exists. Overwrite?", path];
        server_deleted(id: &str) => ["✓ 已删除服务器 '{}'", id] | ["✓ Deleted server '{}'", id];
        server_enabled(id: &str) => ["✓ 已启用服务器 '{}'", id] | ["✓ Enabled server '{}'", id];
        server_disabled(id: &str) => ["✓ 已禁用服务器 '{}'", id] | ["✓ Disabled server '{}'", id];
        servers_imported(count: usize) => ["✓ 已导入 {count} 个 MCP 服务器"] | ["✓ Imported {count} MCP server(s)"];
        command_valid(cmd: &str) => ["✓ 命令 '{}' 有效", cmd] | ["✓ Command '{}' is valid", cmd];
        command_invalid(cmd: &str) => ["✗ 命令 '{}' 未找到", cmd] | ["✗ Command '{}' not found", cmd];
        prompt_deleted(id: &str) => ["✓ 已删除提示词 '{}'", id] | ["✓ Deleted prompt '{}'", id];
        tui_update_version_info(current: &str, new: &str) => ["当前: v{current} → 最新: {new}"] | ["Current: v{current} → Latest: {new}"];
        tui_update_downloading_kb(kb: u64) => ["已下载 {kb} KB"] | ["Downloaded {kb} KB"];
        tui_update_downloading_progress(pct: u64, downloaded_kb: u64, total_kb: u64) => ["{pct}% ({downloaded_kb} / {total_kb} KB)"] | ["{pct}% ({downloaded_kb} / {total_kb} KB)"];
        tui_update_success(tag: &str) => ["已更新到 {tag}，按 Enter 退出"] | ["Updated to {tag}. Press Enter to exit."];
        tui_toast_already_latest(v: &str) => ["已是最新版本 v{v}"] | ["Already on latest v{v}"];
        tui_toast_update_downgrade(current: &str, target: &str) => ["当前 v{current} 比 {target} 更新"] | ["Current v{current} is newer than {target}"];
        tui_toast_update_homebrew_required(current: &str, target: &str) => ["发现新版本 {target}（当前 v{current}）\n请使用 brew upgrade cc-switch 更新"] | ["Update {target} is available (current v{current}).\nPlease update with: brew upgrade cc-switch"];
        tui_toast_update_check_failed(err: &str) => ["检查更新失败: {err}"] | ["Update check failed: {err}"];
        tui_toast_update_bg_success(tag: &str) => ["后台更新到 {tag} 完成"] | ["Background update to {tag} complete"];
        tui_toast_update_bg_failed(err: &str) => ["后台更新失败: {err}"] | ["Background update failed: {err}"];
        config_dir_is_system_dir(dir: &str, resolved: &str) => ["CC_SWITCH_CONFIG_DIR 不能设置为系统目录: {dir}（解析后: {resolved}）"] | ["CC_SWITCH_CONFIG_DIR must not be a system directory: {dir} (resolved: {resolved})"];
        config_dir_invalid_last_component(path: &str) => ["配置目录路径无效，无法解析最后一层目录: {path}"] | ["Invalid config directory path; unable to resolve the final directory component: {path}"];
        config_dir_only_final_component_may_be_missing(path: &str) => ["配置目录路径无效，仅允许最后一层目录不存在: {path}"] | ["Invalid config directory path; only the final directory component may be missing: {path}"];
    }

    pub fn tui_rule(width: usize) -> String {
        if is_chinese() {
            "─".repeat(width)
        } else {
            "─".repeat(width)
        }
    }

    pub fn tui_rule_heavy(width: usize) -> String {
        if is_chinese() {
            "═".repeat(width)
        } else {
            "═".repeat(width)
        }
    }

    pub fn tui_default_common_snippet_for_app(app: &str) -> &'static str {
        match app {
            "codex" => "",
            _ => "{}\n",
        }
    }

    /// The static top of the help sheet: global keys, the text-input line,
    /// and the "Page keys" header. The per-page key lines below it are
    /// generated from the keymap registry (see `cli::tui::help`), except the
    /// static bullets returned by the `tui_help_line_*` functions.
    pub fn tui_help_prelude() -> &'static str {
        if is_chinese() {
            "[ ]  切换应用\n←→  切换菜单/内容焦点\n↑↓ 或 h/j/k/l  移动\n/   过滤\nEsc  返回\n?   显示/关闭帮助\n\n文本输入：Ctrl+A/E 行首/行尾，Ctrl+U/K 删除行片段，Ctrl+W 删除前词，Alt+B/F 按词移动\n\n页面快捷键（在页面内容区顶部显示）："
        } else {
            "[ ]  switch app\n←→  focus menu/content\n↑↓ or h/j/k/l  move\n/   filter\nEsc  back\n?   toggle help\n\nText input: Ctrl+A/E move line, Ctrl+U/K delete line parts, Ctrl+W delete word, Alt+B/F move word\n\nPage keys (shown at the top of each page):"
        }
    }

    /// The Providers help line (without the leading "- "). Kept hand-written
    /// because it carries app-scope annotations ("(OpenClaw)" etc.) that the
    /// keymap labels do not, and its keys are app-conditional.
    pub fn tui_help_line_providers(app_type: &crate::app_config::AppType) -> &'static str {
        if matches!(app_type, crate::app_config::AppType::Hermes) {
            if is_chinese() {
                "供应商：Space 添加/移除，Enter/e 编辑，a 新增，c 复制，d 删除，t 测试，r 刷新，x 启用"
            } else {
                "Providers: Space add/remove, Enter/e edit, a add, c copy, d delete, t test, r refresh, x enable"
            }
        } else if is_chinese() {
            "供应商：Space 切换，Enter/e 编辑，a 新增，c 复制，d 删除，t 测试，r 刷新，o 临时启动(Claude/Codex)，f 管理故障转移(Claude/Codex/Gemini)，x 设为默认(OpenClaw)"
        } else {
            "Providers: Space switch, Enter/e edit, a add, c copy, d delete, t test, r refresh, o launch temp (Claude/Codex), f manage failover (Claude/Codex/Gemini), x set default (OpenClaw)"
        }
    }

    /// The Hermes-only Memory help line (without the leading "- ").
    pub fn tui_help_line_memory() -> &'static str {
        if is_chinese() {
            "记忆管理：Enter 编辑，Space/x 启用/禁用，o 打开目录"
        } else {
            "Memory: Enter edit, Space/x toggle, o open directory"
        }
    }

    /// The Config help line (without the leading "- "). Config has no keymap
    /// module yet, so it stays static.
    pub fn tui_help_line_config() -> &'static str {
        if is_chinese() {
            "配置：Enter 打开/执行，e 编辑片段"
        } else {
            "Config: Enter open/run, e edit snippet"
        }
    }

    /// The Settings help line (without the leading "- ").
    pub fn tui_help_line_settings() -> &'static str {
        if is_chinese() {
            "设置：Enter 应用"
        } else {
            "Settings: Enter apply"
        }
    }

    pub fn tui_header_proxy_status(enabled: bool) -> String {
        if is_chinese() {
            format!("代理: {}", if enabled { "开" } else { "关" })
        } else {
            format!("Proxy: {}", if enabled { "On" } else { "Off" })
        }
    }

    pub fn tui_header_proxy_status_with_failover(enabled: bool, failover_enabled: bool) -> String {
        let mut text = tui_header_proxy_status(enabled);
        if enabled && failover_enabled {
            if is_chinese() {
                text.push_str(" · 故障转移");
            } else {
                text.push_str(" · Failover");
            }
        }
        text
    }

    /// The one label every "still working" indicator uses — the home usage
    /// card, the Usage summary bars, the pricing summary. Surfaces that need a
    /// busy indicator reuse this instead of minting their own near-duplicate.
    pub fn tui_refreshing() -> &'static str {
        if is_chinese() {
            "正在刷新"
        } else {
            "Refreshing"
        }
    }

    /// Card title; the range is appended with the shared `·` separator so
    /// ASCII terminals get " Usage - 30d ".
    pub fn tui_home_chart_card_title() -> &'static str {
        if is_chinese() {
            "用量"
        } else {
            "Usage"
        }
    }

    /// Header of the models column inside the usage card.
    pub fn tui_home_chart_list_title() -> &'static str {
        if is_chinese() {
            "模型花费"
        } else {
            "Models by Cost"
        }
    }

    /// Empty state for apps that never import local session logs (Hermes,
    /// OpenClaw): their usage can only come from proxy traffic.
    pub fn tui_home_chart_empty_proxy_only() -> &'static str {
        if is_chinese() {
            "暂无用量：该应用仅统计代理流量"
        } else {
            "No usage yet - this app only records proxy traffic"
        }
    }

    pub fn tui_quota_seconds_ago(count: i64) -> String {
        if is_chinese() {
            format!("{count} 秒前")
        } else if count == 1 {
            "1 second ago".to_string()
        } else {
            format!("{count} seconds ago")
        }
    }

    pub fn tui_quota_minutes_ago(count: i64) -> String {
        if is_chinese() {
            format!("{count} 分钟前")
        } else if count == 1 {
            "1 minute ago".to_string()
        } else {
            format!("{count} minutes ago")
        }
    }

    pub fn tui_quota_hours_ago(count: i64) -> String {
        if is_chinese() {
            format!("{count} 小时前")
        } else if count == 1 {
            "1 hour ago".to_string()
        } else {
            format!("{count} hours ago")
        }
    }

    pub fn tui_quota_days_ago(count: i64) -> String {
        if is_chinese() {
            format!("{count} 天前")
        } else if count == 1 {
            "1 day ago".to_string()
        } else {
            format!("{count} days ago")
        }
    }

    pub fn tui_local_proxy_settings_summary(
        custom_ua: bool,
        headers: usize,
        body_fields: usize,
    ) -> String {
        let mut parts = Vec::new();
        if custom_ua {
            parts.push("User-Agent".to_string());
        }
        if headers > 0 {
            if is_chinese() {
                parts.push(format!("{headers} 个 Header"));
            } else if headers == 1 {
                parts.push("1 header".to_string());
            } else {
                parts.push(format!("{headers} headers"));
            }
        }
        if body_fields > 0 {
            if is_chinese() {
                parts.push(format!("{body_fields} 个 Body 字段"));
            } else if body_fields == 1 {
                parts.push("1 body field".to_string());
            } else {
                parts.push(format!("{body_fields} body fields"));
            }
        }

        if parts.is_empty() {
            if is_chinese() {
                "未配置".to_string()
            } else {
                "Not configured".to_string()
            }
        } else {
            parts.join(" · ")
        }
    }

    pub fn tui_local_proxy_headers_summary(count: usize) -> String {
        if count == 0 {
            if is_chinese() {
                "未配置".to_string()
            } else {
                "Not configured".to_string()
            }
        } else if is_chinese() {
            format!("{count} 个 Header")
        } else if count == 1 {
            "1 header".to_string()
        } else {
            format!("{count} headers")
        }
    }

    pub fn tui_local_proxy_body_summary(count: usize) -> String {
        if count == 0 {
            if is_chinese() {
                "未配置".to_string()
            } else {
                "Not configured".to_string()
            }
        } else if is_chinese() {
            format!("{count} 个字段")
        } else if count == 1 {
            "1 field".to_string()
        } else {
            format!("{count} fields")
        }
    }

    pub fn tui_claude_api_format_value(api_format: &str) -> &'static str {
        match api_format {
            "openai_chat" => {
                if is_chinese() {
                    "OpenAI Chat Completions (需开启代理)"
                } else {
                    "OpenAI Chat Completions (Requires proxy)"
                }
            }
            "openai_responses" => {
                if is_chinese() {
                    "OpenAI Responses API (需开启代理)"
                } else {
                    "OpenAI Responses API (Requires proxy)"
                }
            }
            "gemini_native" => {
                if is_chinese() {
                    "Gemini Native generateContent (需开启代理)"
                } else {
                    "Gemini Native generateContent (Requires proxy)"
                }
            }
            _ => {
                if is_chinese() {
                    "Anthropic Messages (原生)"
                } else {
                    "Anthropic Messages (Native)"
                }
            }
        }
    }

    pub fn tui_codex_api_format_value(api_format: &str) -> &'static str {
        match api_format {
            "openai_chat" => {
                if is_chinese() {
                    "OpenAI Chat Completions (需本地路由)"
                } else {
                    "OpenAI Chat Completions (Local routing)"
                }
            }
            "anthropic" => {
                if is_chinese() {
                    "Anthropic Messages (需本地路由)"
                } else {
                    "Anthropic Messages (Local routing)"
                }
            }
            _ => {
                if is_chinese() {
                    "OpenAI Responses API (原生)"
                } else {
                    "OpenAI Responses API (Native)"
                }
            }
        }
    }

    pub fn tui_codex_anthropic_auth_field_value(api_key_field: &str) -> &'static str {
        if api_key_field == "ANTHROPIC_API_KEY" {
            "ANTHROPIC_API_KEY (x-api-key)"
        } else {
            "ANTHROPIC_AUTH_TOKEN (Authorization)"
        }
    }

    pub fn tui_claude_api_format_requires_proxy_message(api_format: &str) -> String {
        let label = tui_claude_api_format_value(api_format);
        if is_chinese() {
            format!("已切换为 {label}。\n该格式需开启本地代理使用。\n请在主页按 P 打开本地代理。")
        } else {
            format!("Switched to {label}.\nThis format requires the local proxy.\nPress P on the home page to open local proxy.")
        }
    }

    pub fn tui_codex_api_format_requires_proxy_message(api_format: &str) -> String {
        let label = tui_codex_api_format_value(api_format);
        if is_chinese() {
            format!(
                "已切换为 {label}。\n该格式需要本地路由映射。\n使用此供应商时请保持本地代理开启。"
            )
        } else {
            format!("Switched to {label}.\nThis format requires local route mapping.\nKeep the local proxy enabled while using this provider.")
        }
    }

    pub fn tui_codex_prompt_cache_routing_value(mode: &str) -> &'static str {
        match (is_chinese(), mode) {
            (true, "enabled") => "开启",
            (true, "disabled") => "关闭",
            (true, _) => "自动（推荐）",
            (false, "enabled") => "Enabled",
            (false, "disabled") => "Disabled",
            (false, _) => "Auto (recommended)",
        }
    }

    pub fn tui_codex_local_routing_title(provider: &str) -> String {
        let title = tui_label_codex_local_routing();
        if provider.trim().is_empty() {
            title.to_string()
        } else {
            format!("{title} - {provider}")
        }
    }

    pub fn tui_codex_model_catalog_title(provider: &str) -> String {
        if is_chinese() {
            if provider.trim().is_empty() {
                "模型映射".to_string()
            } else {
                format!("模型映射 - {provider}")
            }
        } else if provider.trim().is_empty() {
            "Model Mapping".to_string()
        } else {
            format!("Model Mapping - {provider}")
        }
    }

    pub fn tui_hermes_api_mode_value(api_mode: &str) -> &'static str {
        match api_mode {
            "codex_responses" => {
                if is_chinese() {
                    "OpenAI Responses"
                } else {
                    "OpenAI Responses"
                }
            }
            "anthropic_messages" => {
                if is_chinese() {
                    "Anthropic Messages"
                } else {
                    "Anthropic Messages"
                }
            }
            "bedrock_converse" => {
                if is_chinese() {
                    "AWS Bedrock Converse"
                } else {
                    "AWS Bedrock Converse"
                }
            }
            _ => {
                if is_chinese() {
                    "OpenAI Chat Completions"
                } else {
                    "OpenAI Chat Completions"
                }
            }
        }
    }

    pub fn tui_openclaw_models_summary(total: usize) -> String {
        if is_chinese() {
            if total == 0 {
                "未配置模型".to_string()
            } else {
                format!(
                    "{total} 个模型（1 主模型 + {} 回退）",
                    total.saturating_sub(1)
                )
            }
        } else if total == 0 {
            "No models configured".to_string()
        } else {
            format!(
                "{total} models (1 primary + {} fallbacks)",
                total.saturating_sub(1)
            )
        }
    }

    pub fn tui_hermes_models_summary(total: usize) -> String {
        if is_chinese() {
            if total == 0 {
                "未配置模型".to_string()
            } else {
                format!("已配置 {total} 个模型")
            }
        } else if total == 0 {
            "No models configured".to_string()
        } else {
            format!("{total} models configured")
        }
    }

    pub fn tui_hermes_models_title(provider_name: &str) -> String {
        let name = provider_name.trim();
        if is_chinese() {
            if name.is_empty() {
                "Hermes 模型列表".to_string()
            } else {
                format!("Hermes 模型列表: {name}")
            }
        } else if name.is_empty() {
            "Hermes Models".to_string()
        } else {
            format!("Hermes Models: {name}")
        }
    }

    pub fn tui_hermes_model_id_label(index: usize) -> String {
        if is_chinese() {
            if index == 1 {
                format!("模型 {index} ID（默认模型）")
            } else {
                format!("模型 {index} ID（备选模型）")
            }
        } else if index == 1 {
            format!("Model {index} ID (Default)")
        } else {
            format!("Model {index} ID (Alternate)")
        }
    }

    pub fn tui_hermes_memory_toggle_saved(label: &str, enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                format!("已启用 {label}")
            } else {
                format!("已禁用 {label}")
            }
        } else if enabled {
            format!("Enabled {label}")
        } else {
            format!("Disabled {label}")
        }
    }

    pub fn tui_mcp_key_value_entry_count(count: usize) -> String {
        if is_chinese() {
            format!("{count} 项")
        } else if count == 1 {
            "1 entry".to_string()
        } else {
            format!("{count} entries")
        }
    }

    /// Singular label for the provider form's Template field row, which holds
    /// one selection. The plural `tui_form_templates_title` still titles the
    /// MCP chips box, which shows the whole list at once.
    pub fn tui_label_provider_template() -> &'static str {
        if is_chinese() {
            "模板"
        } else {
            "Template"
        }
    }

    pub fn tui_usage_query_title(provider: &str) -> String {
        if provider.trim().is_empty() {
            tui_usage_query_configure_title().to_string()
        } else {
            format!("{} - {provider}", tui_usage_query_configure_title())
        }
    }

    pub fn tui_usage_query_notice_title() -> &'static str {
        tui_usage_query_configure_title()
    }

    pub fn tui_claude_model_label_for_index(idx: usize) -> &'static str {
        match idx {
            0 => tui_claude_default_haiku_model_label(),
            1 => tui_claude_default_sonnet_model_label(),
            2 => tui_claude_default_opus_model_label(),
            3 => tui_claude_default_fable_model_label(),
            4 => tui_claude_subagent_model_label(),
            _ => "",
        }
    }

    pub fn tui_model_fetch_popup_title(fetching: bool) -> String {
        if is_chinese() {
            if fetching {
                "选择模型 (获取中...)".to_string()
            } else {
                "选择模型".to_string()
            }
        } else if fetching {
            "Select Model (Fetching...)".to_string()
        } else {
            "Select Model".to_string()
        }
    }

    #[cfg(feature = "cli")]
    pub fn tui_settings_theme_mode_name(mode: crate::cli::tui::theme::ThemeMode) -> &'static str {
        use crate::cli::tui::theme::ThemeMode;
        if is_chinese() {
            match mode {
                ThemeMode::Auto => "自动",
                ThemeMode::Dark => "深色",
                ThemeMode::Light => "浅色",
            }
        } else {
            match mode {
                ThemeMode::Auto => "Auto",
                ThemeMode::Dark => "Dark",
                ThemeMode::Light => "Light",
            }
        }
    }

    #[cfg(feature = "cli")]
    pub fn tui_settings_icon_mode_name(mode: crate::cli::tui::icons::IconMode) -> &'static str {
        use crate::cli::tui::icons::IconMode;
        if is_chinese() {
            match mode {
                IconMode::Auto => "自动",
                IconMode::Emoji => "表情",
                IconMode::Ascii => "ASCII",
            }
        } else {
            match mode {
                IconMode::Auto => "Auto",
                IconMode::Emoji => "Emoji",
                IconMode::Ascii => "ASCII",
            }
        }
    }

    /// Native Codex keeps its own login when no managed account is bound.
    pub fn tui_codex_native_login() -> &'static str {
        if is_chinese() {
            "使用 Codex 原生登录（不托管）"
        } else {
            "Use native Codex login (unmanaged)"
        }
    }

    pub fn tui_managed_accounts_count(count: usize) -> String {
        if is_chinese() {
            format!("{count} 个账号")
        } else if count == 1 {
            "1 account".to_string()
        } else {
            format!("{count} accounts")
        }
    }

    pub fn tui_settings_proxy_stop_before_edit_hint(current_app_is_active: bool) -> &'static str {
        if is_chinese() {
            if current_app_is_active {
                "修改监听地址：需先停止本地代理。修改监听端口：需先停止当前应用的代理路由。改完后重新启动路由生效。"
            } else {
                "修改监听地址：需先停止本地代理。监听端口可以修改。改完后重新启动路由生效。"
            }
        } else if current_app_is_active {
            "Listen address: stop the proxy to edit. Listen port: stop this app's route to edit. Restart routing after changes."
        } else {
            "Listen address: stop the proxy to edit. Listen port can be edited. Restart routing after changes."
        }
    }

    pub fn tui_confirm_remove_repo_message(owner: &str, name: &str) -> String {
        let repo = format!("{owner}/{name}");
        if is_chinese() {
            format!("确认移除仓库 '{repo}'？")
        } else {
            format!("Remove repository '{repo}'?")
        }
    }

    pub fn tui_skills_unmanaged_title() -> &'static str {
        tui_skills_import_title()
    }

    pub fn tui_skills_unmanaged_hint() -> &'static str {
        tui_skills_import_description()
    }

    pub fn tui_skills_storage_location_name(
        location: crate::services::skill::SkillStorageLocation,
    ) -> &'static str {
        match location {
            crate::services::skill::SkillStorageLocation::CcSwitch => {
                "CC Switch (~/.cc-switch/skills)"
            }
            crate::services::skill::SkillStorageLocation::Unified => "Unified (~/.agents/skills)",
        }
    }

    pub fn tui_confirm_skills_storage_location(
        location: crate::services::skill::SkillStorageLocation,
        count: usize,
    ) -> String {
        let target = tui_skills_storage_location_name(location);
        if is_chinese() {
            format!("将把 {count} 个已管理技能迁移到 {target}，并刷新各应用的技能部署。继续吗？")
        } else {
            format!("Move {count} managed Skill(s) to {target} and refresh their app deployments?")
        }
    }

    pub fn tui_skills_sync_method_name(method: crate::services::skill::SyncMethod) -> &'static str {
        match method {
            crate::services::skill::SyncMethod::Auto
            | crate::services::skill::SyncMethod::Symlink => {
                if is_chinese() {
                    "软连接"
                } else {
                    "Symlink"
                }
            }
            crate::services::skill::SyncMethod::Copy => {
                if is_chinese() {
                    "文件复制"
                } else {
                    "Copy Files"
                }
            }
        }
    }

    pub fn tui_config_cloud_sync_title() -> &'static str {
        tui_config_item_cloud_sync()
    }

    pub fn tui_cloud_sync_backend_state_changed(backend: &str, enabled: bool) -> String {
        if is_chinese() {
            format!("{backend} 已{}", if enabled { "启用" } else { "禁用" })
        } else {
            format!(
                "{backend} {}.",
                if enabled { "enabled" } else { "disabled" }
            )
        }
    }

    pub fn tui_s3_loading_title_prepare_restore() -> &'static str {
        tui_s3_loading_title_prepare_upload()
    }

    pub fn tui_s3_confirm_upload_message(
        info: Option<&crate::services::S3RemoteInfo>,
        target: &str,
    ) -> String {
        match (is_chinese(), info) {
            (true, Some(info)) => format!(
                "目标：{target}\n现有快照设备：{}\n现有快照时间：{}\n\n继续将覆盖远端快照。按 Enter 确认。",
                info.device_name, info.created_at
            ),
            (false, Some(info)) => format!(
                "Target: {target}\nExisting device: {}\nExisting snapshot: {}\n\nContinuing will overwrite the remote snapshot. Press Enter to confirm.",
                info.device_name, info.created_at
            ),
            (true, None) => format!(
                "目标：{target}\n远端尚无快照。\n\n继续将创建新的远端快照。按 Enter 确认。"
            ),
            (false, None) => format!(
                "Target: {target}\nNo remote snapshot exists yet.\n\nContinuing will create a new remote snapshot. Press Enter to confirm."
            ),
        }
    }

    pub fn tui_s3_confirm_restore_message(
        info: &crate::services::S3RemoteInfo,
        source: &str,
    ) -> String {
        let db_version = info
            .db_compat_version
            .map_or_else(|| "—".to_string(), |version| version.to_string());
        let artifacts = if info.artifacts.is_empty() {
            "—".to_string()
        } else {
            info.artifacts.join(", ")
        };
        if is_chinese() {
            format!(
                "来源：{source}\n设备：{}\n时间：{}\n数据库兼容版本：{}\n文件：{}\n\n继续将覆盖本地数据库和 Skills。按 Enter 确认。",
                info.device_name, info.created_at, db_version, artifacts
            )
        } else {
            format!(
                "Source: {source}\nDevice: {}\nSnapshot: {}\nDatabase compatibility: {}\nArtifacts: {}\n\nContinuing will overwrite the local database and Skills. Press Enter to confirm.",
                info.device_name, info.created_at, db_version, artifacts
            )
        }
    }

    pub fn tui_openclaw_config_env_title() -> &'static str {
        tui_config_item_openclaw_env()
    }

    pub fn tui_openclaw_workspace_title() -> &'static str {
        tui_config_item_openclaw_workspace()
    }

    pub fn tui_openclaw_workspace_daily_memory_count(count: usize) -> String {
        if is_chinese() {
            format!("{count} 个文件")
        } else if count == 1 {
            "1 file".to_string()
        } else {
            format!("{count} files")
        }
    }

    pub fn tui_openclaw_config_tools_title() -> &'static str {
        tui_config_item_openclaw_tools()
    }

    pub fn tui_toast_openclaw_tools_save_result(success: bool) -> &'static str {
        if success {
            if is_chinese() {
                "工具权限已保存"
            } else {
                "Tool permissions saved"
            }
        } else if is_chinese() {
            "保存工具权限失败"
        } else {
            "Failed to save tool permissions"
        }
    }

    pub fn tui_toast_openclaw_agents_save_result(success: bool) -> &'static str {
        if success {
            if is_chinese() {
                "Agents 配置已保存"
            } else {
                "Agents config saved"
            }
        } else if is_chinese() {
            "保存 Agents 配置失败"
        } else {
            "Failed to save agents config"
        }
    }

    pub fn tui_openclaw_config_agents_title() -> &'static str {
        tui_config_item_openclaw_agents()
    }

    pub fn tui_confirm_copy_provider_title() -> &'static str {
        if is_chinese() {
            "复制供应商"
        } else {
            // On the provider form we use "copy", however we use "duplicate" here to make it more clear.
            "Duplicate(copy) Provider"
        }
    }

    pub fn tui_speedtest_line_url(url: &str) -> String {
        format!("URL: {}", url)
    }

    pub fn tui_toast_skills_update_check_finished(updates: usize, failures: usize) -> String {
        if failures > 0 {
            if is_chinese() {
                format!("发现 {updates} 个更新；{failures} 项检查失败。")
            } else {
                format!("Found {updates} update(s); {failures} check(s) failed.")
            }
        } else if updates == 0 {
            if is_chinese() {
                "Skills 已是最新。".to_string()
            } else {
                "Skills are up to date.".to_string()
            }
        } else if is_chinese() {
            format!("发现 {updates} 个可用更新。")
        } else {
            format!("Found {updates} available update(s).")
        }
    }

    pub fn tui_toast_skills_updated(updated: usize, failures: usize) -> String {
        if failures > 0 {
            if is_chinese() {
                format!("已更新 {updated} 个 Skill；{failures} 项需要处理。")
            } else {
                format!("Updated {updated} skill(s); {failures} issue(s) need attention.")
            }
        } else if is_chinese() {
            format!("已更新 {updated} 个 Skill。")
        } else {
            format!("Updated {updated} skill(s).")
        }
    }

    pub fn tui_toast_skill_toggled(directory: &str, enabled: bool) -> String {
        if is_chinese() {
            format!("{} {directory}", if enabled { "已启用" } else { "已禁用" })
        } else {
            format!(
                "{} {directory}",
                if enabled { "Enabled" } else { "Disabled" }
            )
        }
    }

    pub fn tui_toast_repo_toggled(enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                "仓库已启用。".to_string()
            } else {
                "仓库已禁用。".to_string()
            }
        } else if enabled {
            "Repository enabled.".to_string()
        } else {
            "Repository disabled.".to_string()
        }
    }

    pub fn tui_toast_skip_claude_onboarding_toggled(enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                "已跳过 Claude Code 初次安装确认。".to_string()
            } else {
                "已恢复 Claude Code 初次安装确认。".to_string()
            }
        } else if enabled {
            "Claude Code onboarding confirmation will be skipped.".to_string()
        } else {
            "Claude Code onboarding confirmation restored.".to_string()
        }
    }

    pub fn tui_toast_claude_plugin_integration_toggled(enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                "已启用 Claude Code for VSCode 插件联动。".to_string()
            } else {
                "已关闭 Claude Code for VSCode 插件联动。".to_string()
            }
        } else if enabled {
            "Claude Code for VSCode integration enabled.".to_string()
        } else {
            "Claude Code for VSCode integration disabled.".to_string()
        }
    }

    pub fn tui_toast_codex_official_auth_preservation_toggled(enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                "已开启非接管切换时的官方登录保留。".to_string()
            } else {
                "已关闭非接管切换时的官方登录保留。".to_string()
            }
        } else if enabled {
            "Official login preservation for direct switches enabled.".to_string()
        } else {
            "Official login preservation for direct switches disabled.".to_string()
        }
    }

    pub fn tui_toast_codex_unified_session_history_toggled(enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                "已启用统一 Codex 会话历史。".to_string()
            } else {
                "已关闭统一 Codex 会话历史。".to_string()
            }
        } else if enabled {
            "Unified Codex session history enabled.".to_string()
        } else {
            "Unified Codex session history disabled.".to_string()
        }
    }

    pub fn tui_toast_codex_unified_session_history_already(enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                "统一 Codex 会话历史已经开启。".to_string()
            } else {
                "统一 Codex 会话历史已经关闭。".to_string()
            }
        } else if enabled {
            "Unified Codex session history is already enabled.".to_string()
        } else {
            "Unified Codex session history is already disabled.".to_string()
        }
    }

    pub fn tui_toast_mcp_updated_live_sync_skipped(apps: &[&str]) -> String {
        let list = if is_chinese() {
            apps.join("、")
        } else {
            apps.join(", ")
        };

        if is_chinese() {
            format!(
                "MCP 已更新，但以下客户端未初始化，已跳过写入 live 文件：{list}；先运行一次对应客户端初始化后再试。"
            )
        } else {
            format!(
                "MCP updated, but live sync skipped for uninitialized client(s): {list}; run them once to initialize, then retry."
            )
        }
    }

    pub fn tui_toast_proxy_takeover_updated(app: &str, enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                format!("已将 {app} 接管到前台代理。")
            } else {
                format!("已将 {app} 恢复到 live 配置。")
            }
        } else if enabled {
            format!("{app} now uses the foreground proxy.")
        } else {
            format!("{app} restored to its live config.")
        }
    }

    pub fn tui_toast_proxy_managed_current_app_updated(app: &str, enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                format!("{app} 已走 cc-switch 代理。")
            } else {
                format!("{app} 已恢复 live 配置。")
            }
        } else if enabled {
            format!("{app} now routes through cc-switch.")
        } else {
            format!("{app} restored to its live config.")
        }
    }

    pub fn tui_toast_proxy_managed_updated_refresh_failed(
        app: &str,
        enabled: bool,
        err: &str,
    ) -> String {
        if is_chinese() {
            if enabled {
                format!("{app} 已走 cc-switch 代理，但状态刷新失败：{err}")
            } else {
                format!("{app} 已恢复 live 配置，但状态刷新失败：{err}")
            }
        } else if enabled {
            format!(
                "{app} now routes through cc-switch, but its status could not be refreshed: {err}"
            )
        } else {
            format!(
                "{app} restored to its live config, but its status could not be refreshed: {err}"
            )
        }
    }

    pub fn menu_home() -> &'static str {
        let (en, zh) = menu_home_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_home_variants() -> (&'static str, &'static str) {
        ("🏠 Home", "🏠 首页")
    }

    pub fn menu_manage_providers() -> &'static str {
        let (en, zh) = menu_manage_providers_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_manage_providers_variants() -> (&'static str, &'static str) {
        ("🔑 Providers", "🔑 供应商")
    }

    pub fn menu_usage() -> &'static str {
        let (en, zh) = menu_usage_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_usage_variants() -> (&'static str, &'static str) {
        ("📊 Usage", "📊 使用统计")
    }

    pub fn menu_pricing() -> &'static str {
        let (en, zh) = menu_pricing_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_pricing_variants() -> (&'static str, &'static str) {
        ("💵 Pricing", "💵 模型定价")
    }

    pub fn menu_manage_sessions() -> &'static str {
        let (en, zh) = menu_manage_sessions_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_manage_sessions_variants() -> (&'static str, &'static str) {
        ("🕘 Sessions", "🕘 会话")
    }

    pub fn menu_manage_mcp() -> &'static str {
        let (en, zh) = menu_manage_mcp_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_manage_mcp_variants() -> (&'static str, &'static str) {
        ("🔌 MCP Servers", "🔌 MCP 服务器")
    }

    pub fn menu_manage_prompts() -> &'static str {
        let (en, zh) = menu_manage_prompts_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_manage_prompts_variants() -> (&'static str, &'static str) {
        ("💬 Prompts", "💬 提示词")
    }

    pub fn menu_pi_system_prompts() -> &'static str {
        let (en, zh) = menu_pi_system_prompts_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_pi_system_prompts_variants() -> (&'static str, &'static str) {
        ("🧠 System Prompts", "🧠 系统提示词")
    }

    pub fn menu_pi_prompt_templates() -> &'static str {
        let (en, zh) = menu_pi_prompt_templates_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_pi_prompt_templates_variants() -> (&'static str, &'static str) {
        ("📝 Prompt Templates", "📝 提示词模板")
    }

    pub fn menu_manage_config() -> &'static str {
        let (en, zh) = menu_manage_config_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_manage_config_variants() -> (&'static str, &'static str) {
        ("📋 Configuration", "📋 配置")
    }

    pub fn menu_manage_skills() -> &'static str {
        let (en, zh) = menu_manage_skills_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_manage_skills_variants() -> (&'static str, &'static str) {
        ("🧩 Skills", "🧩 技能")
    }

    pub fn menu_openclaw_workspace() -> &'static str {
        let (en, zh) = menu_openclaw_workspace_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_openclaw_workspace_variants() -> (&'static str, &'static str) {
        ("📁 Workspace Files", "📁 Workspace 文件管理")
    }

    pub fn menu_openclaw_env() -> &'static str {
        let (en, zh) = menu_openclaw_env_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_openclaw_env_variants() -> (&'static str, &'static str) {
        ("🌱 Env Variables", "🌱 环境变量")
    }

    pub fn menu_openclaw_tools() -> &'static str {
        let (en, zh) = menu_openclaw_tools_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_openclaw_tools_variants() -> (&'static str, &'static str) {
        ("🔐 Tool Permissions", "🔐 工具权限")
    }

    pub fn menu_openclaw_agents() -> &'static str {
        let (en, zh) = menu_openclaw_agents_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_openclaw_agents_variants() -> (&'static str, &'static str) {
        ("🤖 Agents Config", "🤖 Agents 配置")
    }

    pub fn menu_hermes_memory() -> &'static str {
        let (en, zh) = menu_hermes_memory_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_hermes_memory_variants() -> (&'static str, &'static str) {
        ("🧠 Memory", "🧠 记忆管理")
    }

    pub fn menu_settings() -> &'static str {
        let (en, zh) = menu_settings_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_settings_variants() -> (&'static str, &'static str) {
        ("🔧 Settings", "🔧 设置")
    }

    pub fn menu_exit() -> &'static str {
        let (en, zh) = menu_exit_variants();
        if is_chinese() {
            zh
        } else {
            en
        }
    }

    pub fn menu_exit_variants() -> (&'static str, &'static str) {
        ("🚪 Exit", "🚪 退出")
    }

    pub fn tui_sessions_messages_title_with_filter(query: Option<&str>) -> String {
        let mut title = tui_sessions_messages_title().to_string();
        if let Some(query) = query.filter(|value| !value.trim().is_empty()) {
            if is_chinese() {
                title.push_str(&format!(" · 搜索: {}", query.trim()));
            } else {
                title.push_str(&format!(" · Search: {}", query.trim()));
            }
        }
        title
    }

    pub fn tui_sessions_summary(total: usize, visible: usize) -> String {
        if is_chinese() {
            if total == visible {
                format!("{total} 个会话")
            } else {
                format!("{visible} / {total} 个会话")
            }
        } else if total == visible {
            format!("{total} sessions")
        } else {
            format!("{visible} / {total} sessions")
        }
    }

    pub fn tui_sessions_project_count(count: usize) -> String {
        if is_chinese() {
            format!("{count} 个会话")
        } else if count == 1 {
            "1 session".to_string()
        } else {
            format!("{count} sessions")
        }
    }

    pub fn tui_sessions_days_ago(count: i64) -> String {
        if is_chinese() {
            format!("{count} 天前")
        } else if count == 1 {
            "1 day ago".to_string()
        } else {
            format!("{count} days ago")
        }
    }

    pub fn tui_sessions_role_label(role: &str) -> String {
        match role.to_lowercase().as_str() {
            "assistant" => {
                if is_chinese() {
                    "助手".to_string()
                } else {
                    "AI".to_string()
                }
            }
            "user" => {
                if is_chinese() {
                    "用户".to_string()
                } else {
                    "User".to_string()
                }
            }
            "system" => {
                if is_chinese() {
                    "系统".to_string()
                } else {
                    "System".to_string()
                }
            }
            "tool" => {
                if is_chinese() {
                    "工具".to_string()
                } else {
                    "Tool".to_string()
                }
            }
            other => other.to_string(),
        }
    }

    pub fn skills_confirm_toggle(name: &str, app: &str, enabled: bool) -> String {
        if is_chinese() {
            if enabled {
                format!("确认启用 '{name}' 到 {app}？")
            } else {
                format!("确认在 {app} 禁用 '{name}'？")
            }
        } else if enabled {
            format!("Enable '{name}' for {app}?")
        } else {
            format!("Disable '{name}' for {app}?")
        }
    }

    pub fn codex_dual_write_info(env_key: &str, _api_key: &str) -> String {
        if is_chinese() {
            format!(
                "✓ 双写模式已启用（兼容所有 Codex 版本）\n\
                  • 旧版本 Codex: 将使用 auth.json 中的 API Key\n\
                  • Codex 0.64+: 可使用环境变量 {} (更安全)\n\
                    例如: export {}=\"your-api-key\"",
                env_key, env_key
            )
        } else {
            format!(
                "✓ Dual-write mode enabled (compatible with all Codex versions)\n\
                  • Legacy Codex: Will use API Key from auth.json\n\
                  • Codex 0.64+: Can use env variable {} (more secure)\n\
                    Example: export {}=\"your-api-key\"",
                env_key, env_key
            )
        }
    }

    pub fn language_changed() -> &'static str {
        // Rendered as a success toast, which already prepends a checkmark.
        if is_chinese() {
            "语言已更改"
        } else {
            "Language changed"
        }
    }

    pub fn skip_claude_onboarding_confirm(enable: bool, path: &str) -> String {
        if is_chinese() {
            if enable {
                format!(
                    "确认启用跳过 Claude Code 初次安装确认？\n将写入 {path}: hasCompletedOnboarding=true"
                )
            } else {
                format!(
                    "确认恢复 Claude Code 初次安装确认？\n将从 {path} 删除 hasCompletedOnboarding"
                )
            }
        } else if enable {
            format!(
                "Enable skipping Claude Code onboarding confirmation?\nWrites hasCompletedOnboarding=true to {path}"
            )
        } else {
            format!(
                "Disable skipping Claude Code onboarding confirmation?\nRemoves hasCompletedOnboarding from {path}"
            )
        }
    }

    pub fn skip_claude_onboarding_changed(enable: bool) -> String {
        if is_chinese() {
            if enable {
                "✓ 已启用：跳过 Claude Code 初次安装确认".to_string()
            } else {
                "✓ 已恢复 Claude Code 初次安装确认".to_string()
            }
        } else if enable {
            "✓ Skip Claude Code onboarding confirmation enabled".to_string()
        } else {
            "✓ Claude Code onboarding confirmation restored".to_string()
        }
    }

    pub fn enable_claude_plugin_integration_confirm(enable: bool, path: &str) -> String {
        if is_chinese() {
            if enable {
                format!(
                    "确认启用 Claude Code for VSCode 插件联动？\n将写入 {path}: primaryApiKey=\"any\""
                )
            } else {
                "确认关闭 Claude Code for VSCode 插件联动？".to_string()
            }
        } else if enable {
            format!(
                "Enable Claude Code for VSCode integration?\nWrites primaryApiKey=\"any\" to {path}"
            )
        } else {
            format!(
                "Disable Claude Code for VSCode integration?\nRemoves primaryApiKey from {path}"
            )
        }
    }

    pub fn enable_claude_plugin_integration_changed(enable: bool) -> String {
        if is_chinese() {
            if enable {
                "✓ 已启用 Claude Code for VSCode 插件联动".to_string()
            } else {
                "✓ 已关闭 Claude Code for VSCode 插件联动".to_string()
            }
        } else if enable {
            "✓ Claude Code for VSCode integration enabled".to_string()
        } else {
            "✓ Claude Code for VSCode integration disabled".to_string()
        }
    }

    pub fn codex_unified_history_enable_title() -> &'static str {
        codex_unified_session_history_label()
    }

    pub fn common_config_snippet_editor_prompt(app: &str) -> String {
        let is_codex = app == "codex";
        if is_chinese() {
            if is_codex {
                format!("编辑 {app} 的通用配置片段（TOML，留空则清除）：")
            } else {
                format!("编辑 {app} 的通用配置片段（JSON 对象，留空则清除）：")
            }
        } else if is_codex {
            format!("Edit common config snippet for {app} (TOML; empty to clear):")
        } else {
            format!("Edit common config snippet for {app} (JSON object; empty to clear):")
        }
    }

    pub fn common_config_snippet_saved() -> &'static str {
        // Rendered as a success toast, which already prepends a checkmark.
        if is_chinese() {
            "已保存通用配置片段"
        } else {
            "Common config snippet saved"
        }
    }

    pub fn common_config_snippet_cleared() -> &'static str {
        // Rendered as a success toast, which already prepends a checkmark.
        if is_chinese() {
            "已清除通用配置片段"
        } else {
            "Common config snippet cleared"
        }
    }

    pub fn tui_common_config_notice_message(app: &str) -> String {
        if is_chinese() {
            format!(
                "通用配置适合保存多个 {app} 供应商共享的插件、环境变量和工具配置。\
                 \n\n有可用片段时，新建供应商会默认勾选“添加通用配置”。\
                 \n\n如果在当前表单里新增了插件、hooks 或环境变量，可以在“通用配置”编辑器里按 F4 从当前编辑内容提取，再按 Ctrl+S 保存片段。"
            )
        } else {
            format!(
                "Common Config is for plugin, environment, and tool settings shared by multiple {app} providers.\
                 \n\nWhen a usable snippet exists, new providers will default to attaching it.\
                 \n\nAfter adding plugins, hooks, or environment variables in this form, open Common Config, press F4 to extract from the current edits, then press Ctrl+S to save the snippet."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{texts, use_test_language, Language};
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn website_url_label_keeps_optional_with_abbrev() {
        let label = texts::website_url_label();
        assert_eq!(label, "Website URL (opt.):");
        assert!(label.contains("(opt.)"));
        assert!(!label.contains("(optional)"));
    }

    #[test]
    fn chinese_tui_copy_avoids_key_mixed_english_labels() {
        let _lang = use_test_language(Language::Chinese);

        assert_eq!(
            texts::provider_duplicated_success("source", "source-copy"),
            "✓ 已复制供应商 'source' 为 'source-copy'"
        );
        assert_eq!(texts::welcome_title(), "CC-Switch");
        assert_eq!(texts::tui_home_section_connection(), "连接信息");
        assert_eq!(texts::tui_home_status_online(), "在线");
        assert_eq!(texts::tui_home_status_offline(), "离线");
        assert_eq!(texts::tui_label_mcp_servers_active(), "已启用");
        assert_eq!(texts::skills_management(), "技能管理");
        assert_eq!(texts::menu_manage_mcp(), "🔌 MCP 服务器");

        // The per-page bullets for MCP/Prompts/Sessions/Skills/Usage are now
        // generated from the keymap registry (covered in cli::tui::help
        // tests); here we pin the static Chinese pieces the help sheet still
        // owns: the prelude and the hand-written Providers/Config/Settings
        // lines.
        let prelude = texts::tui_help_prelude();
        assert!(prelude.contains("文本输入：Ctrl+A/E 行首/行尾"));
        assert!(!prelude.contains("Text input:"));
        let providers = texts::tui_help_line_providers(&crate::app_config::AppType::Claude);
        assert!(providers.contains("供应商：Space 切换"));
        assert!(!providers.contains("供应商详情："));
        assert!(!providers.contains("Providers:"));
        assert!(texts::tui_help_line_config().contains("配置：Enter 打开/执行"));
        assert!(!texts::tui_help_line_config().contains("Config:"));
        assert!(texts::tui_help_line_settings().contains("设置：Enter 应用"));
        assert!(!texts::tui_help_line_settings().contains("Settings:"));
    }

    #[test]
    fn config_dir_validation_messages_are_localized() {
        {
            let _lang = use_test_language(Language::English);
            assert_eq!(
                texts::config_dir_invalid_last_component("/tmp/child/.."),
                "Invalid config directory path; unable to resolve the final directory component: /tmp/child/.."
            );
            assert_eq!(
                texts::config_dir_only_final_component_may_be_missing("/tmp/child/.."),
                "Invalid config directory path; only the final directory component may be missing: /tmp/child/.."
            );
        }

        {
            let _lang = use_test_language(Language::Chinese);
            assert_eq!(
                texts::config_dir_invalid_last_component("/tmp/child/.."),
                "配置目录路径无效，无法解析最后一层目录: /tmp/child/.."
            );
            assert_eq!(
                texts::config_dir_only_final_component_may_be_missing("/tmp/child/.."),
                "配置目录路径无效，仅允许最后一层目录不存在: /tmp/child/.."
            );
        }
    }

    #[test]
    fn proxy_dashboard_copy_is_fully_localized_in_chinese() {
        let _lang = use_test_language(Language::Chinese);

        assert_eq!(texts::tui_home_section_connection(), "连接信息");
        assert_eq!(
            texts::tui_proxy_dashboard_failover_copy(),
            "仅做手动路由，不会自动切换供应商。"
        );
        assert_eq!(
            texts::tui_proxy_dashboard_manual_routing_copy("Claude"),
            "手动路由：Claude 的流量会通过 cc-switch。"
        );
    }

    #[test]
    fn session_resume_fallback_omits_backend_error_details() {
        {
            let _lang = use_test_language(Language::Chinese);
            assert_eq!(
                texts::tui_sessions_toast_resume_fallback(),
                "无法自动打开终端，已显示恢复命令"
            );
            assert_eq!(
                texts::tui_toast_clipboard_request_sent(),
                "复制请求已发送到终端。"
            );
            assert_eq!(texts::tui_toast_copied_to_clipboard(), "已复制到剪贴板。");
        }

        {
            let _lang = use_test_language(Language::English);
            assert_eq!(
                texts::tui_sessions_toast_resume_fallback(),
                "Could not open a terminal; showing the resume command instead."
            );
            assert_eq!(
                texts::tui_toast_clipboard_request_sent(),
                "Clipboard request sent to the terminal."
            );
            assert_eq!(
                texts::tui_toast_copied_to_clipboard(),
                "Copied to clipboard."
            );
        }
    }

    #[test]
    fn full_url_proxy_notice_copy_avoids_orphan_chinese_punctuation() {
        let _lang = use_test_language(Language::Chinese);
        let message = texts::tui_full_url_requires_proxy_message();

        assert_eq!(message.lines().count(), 3);
        assert!(!message.contains('。'));
        assert!(message.contains("主页按 P 开启本地代理"));
    }

    #[test]
    fn openclaw_provider_status_copy_is_fully_localized_in_chinese() {
        let _lang = use_test_language(Language::Chinese);

        assert_eq!(texts::tui_label_openclaw_status(), "状态");
        assert_eq!(texts::tui_label_openclaw_model(), "模型");
        assert_eq!(texts::tui_openclaw_status_default(), "默认");
        assert_eq!(
            texts::tui_openclaw_status_in_config_and_saved(),
            "配置中 + 已保存"
        );
        assert_eq!(texts::tui_openclaw_status_live_only(), "仅当前配置");
        assert_eq!(texts::tui_openclaw_status_saved_only(), "仅已保存");
        assert_eq!(texts::tui_openclaw_status_untracked(), "未跟踪");
    }

    #[test]
    fn test_language_override_does_not_leak_across_threads() {
        let _lang = use_test_language(Language::English);
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let handle = thread::spawn(move || {
            let _lang = use_test_language(Language::Chinese);
            ready_tx.send(()).expect("signal ready");
            release_rx.recv().expect("wait for release");
        });

        ready_rx.recv().expect("wait for child language override");

        assert_eq!(
            texts::tui_home_section_connection(),
            "Connection Details",
            "child thread language override should not affect this test thread"
        );

        release_tx.send(()).expect("release child thread");
        handle.join().expect("join child thread");
    }

    #[test]
    #[ignore = "phase3 baseline benchmark; run explicitly in --release"]
    fn perf_bench_current_language_and_texts() {
        let iterations = 5_000_000usize;
        let started = std::time::Instant::now();
        let mut total_len = 0usize;
        for _ in 0..iterations {
            total_len += std::hint::black_box(texts::tui_home_section_connection()).len();
        }
        let elapsed = started.elapsed();
        eprintln!(
            "BENCH_I18N iterations={iterations} total_len={total_len} elapsed_ms={:.3} per_call_ns={:.2}",
            elapsed.as_secs_f64() * 1_000.0,
            elapsed.as_secs_f64() * 1e9 / iterations as f64
        );
        assert!(total_len > 0);
    }
}
