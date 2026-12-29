use super::*;

impl App {
    pub(super) fn handle_dialog_overlay_key(
        &mut self,
        key: KeyEvent,
        data: &UiData,
    ) -> Option<Action> {
        if let Some(action) = self.handle_codex_history_confirm_key(key) {
            return Some(action);
        }

        if let Some(action) = self.handle_confirm_overlay_key(key, data) {
            return Some(action);
        }

        if let Some(action) = self.handle_text_input_overlay_key(key, data) {
            return Some(action);
        }

        None
    }

    fn handle_codex_history_confirm_key(&mut self, key: KeyEvent) -> Option<Action> {
        let Overlay::CodexHistoryConfirm(confirm) = &mut self.overlay else {
            return None;
        };

        let action = match (confirm.mode, key.code) {
            (CodexHistoryConfirmMode::Enable, KeyCode::Enter) => {
                self.close_overlay();
                Action::SetCodexUnifiedSessionHistory {
                    enabled: true,
                    migrate_existing: false,
                    restore_after_disable: false,
                }
            }
            (CodexHistoryConfirmMode::Enable, KeyCode::Char('y') | KeyCode::Char('Y')) => {
                self.close_overlay();
                Action::SetCodexUnifiedSessionHistory {
                    enabled: true,
                    migrate_existing: true,
                    restore_after_disable: false,
                }
            }
            (
                CodexHistoryConfirmMode::Disable,
                KeyCode::Char(' ') | KeyCode::Char('x') | KeyCode::Char('X'),
            ) if confirm.show_restore_checkbox => {
                confirm.restore_checked = !confirm.restore_checked;
                Action::None
            }
            (
                CodexHistoryConfirmMode::Disable,
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter,
            ) => {
                let restore = confirm.show_restore_checkbox && confirm.restore_checked;
                self.close_overlay();
                Action::SetCodexUnifiedSessionHistory {
                    enabled: false,
                    migrate_existing: false,
                    restore_after_disable: restore,
                }
            }
            (_, KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc) => {
                self.close_overlay();
                Action::None
            }
            _ => Action::None,
        };

        Some(action)
    }

    fn handle_confirm_overlay_key(&mut self, key: KeyEvent, data: &UiData) -> Option<Action> {
        let Overlay::Confirm(confirm) = &self.overlay else {
            return None;
        };
        let confirm = confirm.clone();
        if let ConfirmAction::ClaudeEditorConflict { submit, content } = confirm.action {
            use crate::services::provider::claude_editor::ConflictPolicy;
            let policy = match key.code {
                KeyCode::Char('m') | KeyCode::Char('M') => ConflictPolicy::KeepMine,
                KeyCode::Char('t') | KeyCode::Char('T') => ConflictPolicy::KeepTheirs,
                KeyCode::Esc => {
                    self.close_overlay();
                    return Some(Action::None);
                }
                _ => return Some(Action::None),
            };
            if let Some(FormState::ProviderAdd(form)) = self.form.as_mut() {
                if let Some(editor) = form.claude_editor.as_mut() {
                    editor.on_conflict = policy;
                }
            }
            self.close_overlay();
            return Some(Action::EditorSubmit { submit, content });
        }

        let action = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                let action = match &confirm.action {
                    ConfirmAction::ClaudeEditorConflict { .. } => Action::None,
                    ConfirmAction::ClaudeCopyInactive => {
                        if let Some(FormState::ProviderAdd(form)) = self.form.as_mut() {
                            let mut value = form.to_provider_json_value();
                            crate::services::provider::claude_editor::copy_inactive_fields(
                                &mut value["settingsConfig"],
                                &form.claude_inactive,
                            );
                            if let Ok(provider) = serde_json::from_value(value) {
                                form.apply_provider_json_to_fields(&provider);
                                form.claude_inactive.clear();
                            }
                        }
                        Action::None
                    }
                    ConfirmAction::Quit => Action::Quit,
                    ConfirmAction::ProviderDelete { id } => {
                        Action::ProviderDelete { id: id.clone() }
                    }
                    ConfirmAction::ProviderCopy { id } => {
                        if let Some(row) = data.providers.rows.iter().find(|r| &r.id == id) {
                            self.open_provider_copy_form(row, data);
                        }
                        // No action as we open a new form immediately
                        return Some(Action::None);
                    }
                    ConfirmAction::ProviderRemoveFromConfig { id } => {
                        Action::ProviderRemoveFromConfig { id: id.clone() }
                    }
                    ConfirmAction::McpDelete { id } => Action::McpDelete { id: id.clone() },
                    ConfirmAction::PromptDelete { id } => Action::PromptDelete { id: id.clone() },
                    ConfirmAction::PiSystemPromptDelete {
                        kind,
                        expected_revision,
                    } => Action::PiSystemPromptDelete {
                        kind: *kind,
                        expected_revision: expected_revision.clone(),
                    },
                    ConfirmAction::PiPromptTemplateDelete {
                        slug,
                        expected_revision,
                    } => Action::PiPromptTemplateDelete {
                        slug: slug.clone(),
                        expected_revision: expected_revision.clone(),
                    },
                    ConfirmAction::PricingDelete { model_id } => Action::PricingDelete {
                        model_id: model_id.clone(),
                    },
                    ConfirmAction::SessionDelete {
                        key,
                        provider_id,
                        session_id,
                        source_path,
                    } => Action::SessionDelete {
                        key: key.clone(),
                        provider_id: provider_id.clone(),
                        session_id: session_id.clone(),
                        source_path: source_path.clone(),
                    },
                    ConfirmAction::SkillsUninstall { directory } => Action::SkillsUninstall {
                        directory: directory.clone(),
                    },
                    ConfirmAction::SkillsMigrateStorage { location } => {
                        Action::SkillsSetStorageLocation {
                            location: *location,
                        }
                    }
                    ConfirmAction::SkillsRepoRemove { owner, name } => Action::SkillsRepoRemove {
                        owner: owner.clone(),
                        name: name.clone(),
                    },
                    ConfirmAction::ConfigImport { path } => {
                        Action::ConfigImport { path: path.clone() }
                    }
                    ConfirmAction::ConfigRestoreBackup { id } => {
                        Action::ConfigRestoreBackup { id: id.clone() }
                    }
                    ConfirmAction::ConfigReset => Action::ConfigReset,
                    ConfirmAction::SettingsSetSkipClaudeOnboarding { enabled } => {
                        Action::SetSkipClaudeOnboarding { enabled: *enabled }
                    }
                    ConfirmAction::SettingsSetClaudePluginIntegration { enabled } => {
                        Action::SetClaudePluginIntegration { enabled: *enabled }
                    }
                    ConfirmAction::SettingsSetGlobalOutboundProxy { config } => {
                        Action::SetGlobalOutboundProxy {
                            config: config.clone(),
                        }
                    }
                    ConfirmAction::VisibleAppsAutoDetection => {
                        Action::ConfirmVisibleAppsAutoDetection { use_auto: true }
                    }
                    ConfirmAction::VisibleAppsSwitchToManual { apps, selected } => {
                        Action::SwitchVisibleAppsToManual {
                            apps: apps.clone(),
                            selected: *selected,
                        }
                    }
                    ConfirmAction::ProviderApiFormatProxyNotice => Action::None,
                    ConfirmAction::CommonConfigNotice => Action::ConfirmCommonConfigNotice,
                    ConfirmAction::UsageQueryNotice => Action::ConfirmUsageQueryNotice,
                    ConfirmAction::RebuildCodexUsage => Action::UsageRebuildCodex,
                    ConfirmAction::ManagedAuthCancelLogin => {
                        let device_code = self
                            .managed_auth_login
                            .as_ref()
                            .map(|login| login.device_code.clone());
                        self.cancel_managed_auth_login();
                        device_code
                            .map(|device_code| Action::ManagedAuthCancelLogin { device_code })
                            .unwrap_or(Action::None)
                    }
                    ConfirmAction::ProxyEnableAndAutoFailover { app_type } => {
                        Action::EnableProxyAndAutoFailover {
                            app_type: app_type.clone(),
                        }
                    }
                    ConfirmAction::PromptOpenImportCandidate { filename, content } => {
                        Action::PromptOpenImportCandidate {
                            filename: filename.clone(),
                            content: content.clone(),
                        }
                    }
                    ConfirmAction::OpenClawDailyMemoryDelete { filename } => {
                        Action::OpenClawDailyMemoryDelete {
                            filename: filename.clone(),
                        }
                    }
                    ConfirmAction::FormSaveBeforeClose => self.handle_form_save_shortcut(data),
                    ConfirmAction::EditorDiscard => Action::EditorDiscard,
                    ConfirmAction::EditorSaveBeforeClose => {
                        if let Some(editor) = self.editor.as_ref() {
                            Action::EditorSubmit {
                                submit: editor.submit.clone(),
                                content: editor.text(),
                            }
                        } else {
                            Action::None
                        }
                    }
                    ConfirmAction::WebDavMigrateV1ToV2 => Action::ConfigWebDavMigrateV1ToV2,
                    ConfirmAction::CloudSyncTransfer { backend, intent } => {
                        match (backend, intent) {
                            (CloudSyncBackend::WebDav, CloudSyncTransferIntent::Upload) => {
                                Action::ConfigWebDavUpload
                            }
                            (CloudSyncBackend::WebDav, CloudSyncTransferIntent::Restore) => {
                                Action::ConfigWebDavDownload
                            }
                            (CloudSyncBackend::S3Compatible, CloudSyncTransferIntent::Upload) => {
                                Action::ConfigS3Upload {
                                    allow_plaintext_overwrite: false,
                                }
                            }
                            (CloudSyncBackend::S3Compatible, CloudSyncTransferIntent::Restore) => {
                                Action::ConfigS3Download
                            }
                        }
                    }
                    ConfirmAction::S3PlaintextOverwrite => Action::ConfigS3Upload {
                        allow_plaintext_overwrite: true,
                    },
                    ConfirmAction::CloudSyncReset { backend } => match backend {
                        CloudSyncBackend::WebDav => Action::ConfigWebDavReset,
                        CloudSyncBackend::S3Compatible => Action::ConfigS3Reset,
                    },
                    ConfirmAction::ClaudeModelFillAll { source_idx } => {
                        let source_idx = *source_idx;
                        if let Some(FormState::ProviderAdd(provider)) = self.form.as_mut() {
                            provider.fill_claude_models_from(source_idx);
                        }
                        self.overlay = Overlay::ClaudeModelPicker {
                            selected: source_idx,
                            column: ClaudeModelPickerColumn::Model,
                            editing: false,
                        };
                        return Some(Action::None);
                    }
                };
                self.close_overlay();
                action
            }
            KeyCode::Char('n') | KeyCode::Char('N') => {
                if let ConfirmAction::ClaudeModelFillAll { source_idx } = confirm.action {
                    self.overlay = Overlay::ClaudeModelPicker {
                        selected: source_idx,
                        column: ClaudeModelPickerColumn::Model,
                        editing: false,
                    };
                    return Some(Action::None);
                }
                if matches!(confirm.action, ConfirmAction::VisibleAppsAutoDetection) {
                    self.close_overlay();
                    return Some(Action::ConfirmVisibleAppsAutoDetection { use_auto: false });
                }
                if let ConfirmAction::VisibleAppsSwitchToManual { selected, .. } = &confirm.action {
                    self.overlay = Overlay::VisibleAppsPicker {
                        selected: *selected,
                        apps: crate::settings::get_visible_apps(),
                    };
                    return Some(Action::None);
                }
                if matches!(
                    confirm.action,
                    ConfirmAction::CommonConfigNotice | ConfirmAction::UsageQueryNotice
                ) {
                    self.close_overlay();
                    return Some(match confirm.action {
                        ConfirmAction::CommonConfigNotice => Action::ConfirmCommonConfigNotice,
                        ConfirmAction::UsageQueryNotice => Action::ConfirmUsageQueryNotice,
                        _ => Action::None,
                    });
                }
                if matches!(confirm.action, ConfirmAction::EditorSaveBeforeClose) {
                    self.editor = None;
                }
                if matches!(confirm.action, ConfirmAction::FormSaveBeforeClose) {
                    self.form = None;
                }
                self.close_overlay();
                Action::None
            }
            KeyCode::Esc => {
                self.close_overlay();
                match confirm.action {
                    ConfirmAction::CommonConfigNotice => Action::ConfirmCommonConfigNotice,
                    ConfirmAction::UsageQueryNotice => Action::ConfirmUsageQueryNotice,
                    ConfirmAction::VisibleAppsAutoDetection => {
                        Action::ConfirmVisibleAppsAutoDetection { use_auto: false }
                    }
                    ConfirmAction::VisibleAppsSwitchToManual { selected, .. } => {
                        self.overlay = Overlay::VisibleAppsPicker {
                            selected,
                            apps: crate::settings::get_visible_apps(),
                        };
                        Action::None
                    }
                    ConfirmAction::ClaudeModelFillAll { source_idx } => {
                        self.overlay = Overlay::ClaudeModelPicker {
                            selected: source_idx,
                            column: ClaudeModelPickerColumn::Model,
                            editing: false,
                        };
                        Action::None
                    }
                    _ => Action::None,
                }
            }
            _ => Action::None,
        };

        Some(action)
    }

    fn handle_text_input_overlay_key(&mut self, key: KeyEvent, data: &UiData) -> Option<Action> {
        let Overlay::TextInput(input) = &self.overlay else {
            return None;
        };
        let submit = input.submit.clone();

        let action = match key.code {
            KeyCode::Esc => {
                if matches!(
                    submit,
                    TextSubmit::WebDavJianguoyunUsername | TextSubmit::WebDavJianguoyunPassword
                ) {
                    self.webdav_quick_setup_username = None;
                }
                self.overlay = Overlay::None;
                Action::None
            }
            KeyCode::Enter => {
                let raw = match &self.overlay {
                    Overlay::TextInput(input) => input.input.value.trim().to_string(),
                    _ => String::new(),
                };
                self.overlay = Overlay::None;
                self.handle_text_input_submit(submit, raw, data)
            }
            _ => {
                if let Overlay::TextInput(input) = &mut self.overlay {
                    let _ = input.input.apply_key(key);
                }
                Action::None
            }
        };

        Some(action)
    }

    fn handle_text_input_submit(
        &mut self,
        submit: TextSubmit,
        raw: String,
        data: &UiData,
    ) -> Action {
        match submit {
            TextSubmit::ConfigExport => {
                if raw.is_empty() {
                    self.push_toast(texts::tui_toast_export_path_empty(), ToastKind::Warning);
                    return Action::None;
                }
                Action::ConfigExport { path: raw }
            }
            TextSubmit::ConfigImport => {
                if raw.is_empty() {
                    self.push_toast(texts::tui_toast_import_path_empty(), ToastKind::Warning);
                    return Action::None;
                }
                self.overlay = Overlay::Confirm(ConfirmOverlay {
                    title: texts::tui_config_import_title().to_string(),
                    message: texts::tui_confirm_import_message(&raw),
                    action: ConfirmAction::ConfigImport { path: raw },
                });
                Action::None
            }
            TextSubmit::ConfigBackupName => {
                let name = if raw.is_empty() { None } else { Some(raw) };
                Action::ConfigBackup { name }
            }
            TextSubmit::SettingsProxyListenAddress => {
                self.handle_settings_proxy_listen_address_submit(data, raw)
            }
            TextSubmit::SettingsProxyListenPort => {
                self.handle_settings_proxy_listen_port_submit(data, raw)
            }
            TextSubmit::SettingsOutboundProxyUrl => {
                let trimmed = raw.trim().to_string();
                let mut config = self
                    .global_outbound_proxy_draft
                    .clone()
                    .or_else(|| data.config.global_outbound_proxy.clone())
                    .unwrap_or_default();
                if trimmed.is_empty() {
                    config = crate::services::GlobalOutboundProxyConfig::default();
                } else {
                    let submitted_auth = url::Url::parse(&trimmed)
                        .ok()
                        .filter(|url| !url.username().is_empty() || url.password().is_some())
                        .and_then(|_| {
                            crate::services::GlobalOutboundProxyConfig::from_full_url(&trimmed).ok()
                        });
                    if let Some(submitted) = submitted_auth {
                        config = submitted;
                    } else {
                        config.url = trimmed;
                    }
                }
                self.validate_and_save_global_outbound_proxy(
                    TextSubmit::SettingsOutboundProxyUrl,
                    raw,
                    config,
                )
            }
            TextSubmit::SettingsOutboundProxyUsername => {
                let mut config = self
                    .global_outbound_proxy_draft
                    .clone()
                    .or_else(|| data.config.global_outbound_proxy.clone())
                    .unwrap_or_default();
                config.username = raw.clone();
                self.validate_and_save_global_outbound_proxy(
                    TextSubmit::SettingsOutboundProxyUsername,
                    raw,
                    config,
                )
            }
            TextSubmit::SettingsOutboundProxyPassword => {
                let mut config = self
                    .global_outbound_proxy_draft
                    .clone()
                    .or_else(|| data.config.global_outbound_proxy.clone())
                    .unwrap_or_default();
                config.password = raw.clone();
                self.validate_and_save_global_outbound_proxy(
                    TextSubmit::SettingsOutboundProxyPassword,
                    raw,
                    config,
                )
            }
            TextSubmit::SettingsOpenClawConfigDir => {
                let trimmed = raw.trim().to_string();
                let path = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                };
                Action::SetOpenClawConfigDir { path }
            }
            TextSubmit::SettingsPiConfigDir => {
                let trimmed = raw.trim().to_string();
                let path = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                };
                Action::SetPiConfigDir { path }
            }
            TextSubmit::SettingsAgyConfigDir => {
                let trimmed = raw.trim().to_string();
                let path = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                };
                Action::SetAgyConfigDir { path }
            }
            TextSubmit::SettingsPreferredEditor => {
                let trimmed = raw.trim().to_string();
                let command = if trimmed.is_empty() {
                    None
                } else {
                    if let Err(err) =
                        crate::cli::editor::validate_preferred_editor_command(&trimmed)
                    {
                        self.overlay = Overlay::TextInput(TextInputState {
                            title: texts::tui_settings_preferred_editor_label().to_string(),
                            prompt: texts::tui_settings_preferred_editor_prompt().to_string(),
                            input: TextInput::new(trimmed),
                            submit: TextSubmit::SettingsPreferredEditor,
                        });
                        self.push_toast(err.to_string(), ToastKind::Error);
                        return Action::None;
                    }
                    Some(trimmed)
                };
                Action::SetPreferredEditor { command }
            }
            TextSubmit::PiPromptTemplateCreate => {
                if let Err(error) = crate::services::pi_prompt_files::validate_template_slug(&raw) {
                    self.push_toast(error.to_string(), ToastKind::Warning);
                    return Action::None;
                }
                self.open_editor(
                    format!("/{raw}"),
                    EditorKind::Plain,
                    "# Prompt template\n",
                    EditorSubmit::PiPromptTemplate {
                        slug: raw,
                        original_slug: None,
                        expected_revision: "missing".to_string(),
                    },
                );
                Action::None
            }
            TextSubmit::PiPromptTemplateRename {
                original_slug,
                expected_revision,
                content,
            } => {
                if let Err(error) = crate::services::pi_prompt_files::validate_template_slug(&raw) {
                    self.push_toast(error.to_string(), ToastKind::Warning);
                    return Action::None;
                }
                Action::PiPromptTemplateRename {
                    original_slug,
                    new_slug: raw,
                    expected_revision,
                    content,
                }
            }
            TextSubmit::SkillsInstallSpec => {
                if raw.is_empty() {
                    self.push_toast(texts::tui_toast_skill_spec_empty(), ToastKind::Warning);
                    return Action::None;
                }
                Action::SkillsInstall { spec: raw }
            }
            TextSubmit::SkillsDiscoverQuery => {
                self.skills_discover_query = raw.clone();
                Action::SkillsDiscover {
                    query: raw,
                    source: self.skills_discover_source,
                    force: false,
                }
            }
            TextSubmit::SkillsRepoAdd => {
                if raw.is_empty() {
                    self.push_toast(texts::tui_toast_repo_spec_empty(), ToastKind::Warning);
                    return Action::None;
                }
                Action::SkillsRepoAdd { spec: raw }
            }
            TextSubmit::OpenClawDailyMemoryFilename => {
                let filename = raw.trim().to_string();
                let regex = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}\.md$")
                    .expect("valid daily memory regex");
                if !regex.is_match(&filename) {
                    self.push_toast(
                        texts::tui_openclaw_daily_memory_invalid_filename(),
                        ToastKind::Warning,
                    );
                    self.open_daily_memory_filename_prompt(filename);
                    return Action::None;
                }
                Action::OpenClawDailyMemoryOpenFile { filename }
            }
            TextSubmit::OpenClawAgentsRuntimeField { field } => {
                self.handle_openclaw_agents_runtime_submit(field, raw, data)
            }
            TextSubmit::OpenClawToolsRule { section, row } => {
                self.handle_openclaw_tools_rule_submit(section, row, raw, data)
            }
            TextSubmit::UsageCustomRange => match data::parse_usage_custom_range(&raw) {
                Ok(range) => Action::UsageCustomRange { range },
                Err(err) => {
                    self.push_toast(format!("Invalid custom range: {err}"), ToastKind::Warning);
                    self.overlay = Overlay::TextInput(TextInputState {
                        title: if crate::cli::i18n::is_chinese() {
                            "自定义时间区间".to_string()
                        } else {
                            "Custom Range".to_string()
                        },
                        prompt: if crate::cli::i18n::is_chinese() {
                            "格式：YYYY-MM-DD..YYYY-MM-DD".to_string()
                        } else {
                            "Format: YYYY-MM-DD..YYYY-MM-DD".to_string()
                        },
                        input: TextInput::new(raw),
                        submit: TextSubmit::UsageCustomRange,
                    });
                    Action::None
                }
            },
            TextSubmit::ProviderCustomUserAgent => {
                if let Some(FormState::ProviderAdd(provider)) = self.form.as_mut() {
                    provider.custom_user_agent.set(raw);
                }
                Action::None
            }
            TextSubmit::CodexModelCatalogField { row, field } => {
                self.handle_codex_model_catalog_field_submit(row, field, raw)
            }
            TextSubmit::WebDavJianguoyunUsername => self.handle_webdav_username_submit(raw),
            TextSubmit::WebDavJianguoyunPassword => self.handle_webdav_password_submit(raw),
        }
    }

    fn validate_and_save_global_outbound_proxy(
        &mut self,
        submit: TextSubmit,
        raw: String,
        config: crate::services::GlobalOutboundProxyConfig,
    ) -> Action {
        let credential_without_url = config.url.trim().is_empty()
            && matches!(
                submit,
                TextSubmit::SettingsOutboundProxyUsername
                    | TextSubmit::SettingsOutboundProxyPassword
            );
        if credential_without_url {
            if !config.url.trim().is_empty() {
                let url_only = crate::services::GlobalOutboundProxyConfig {
                    url: config.url.clone(),
                    ..Default::default()
                };
                if let Err(error) = url_only.to_full_url() {
                    self.overlay =
                        Overlay::TextInput(global_outbound_proxy_text_input(submit, raw));
                    self.push_toast(global_outbound_proxy_error_message(error), ToastKind::Error);
                    return Action::None;
                }
            }
            self.global_outbound_proxy_draft = Some(config);
            return Action::None;
        }

        if let Err(error) = config.to_full_url() {
            self.overlay = Overlay::TextInput(global_outbound_proxy_text_input(submit, raw));
            self.push_toast(global_outbound_proxy_error_message(error), ToastKind::Error);
            return Action::None;
        }

        self.save_global_outbound_proxy(config)
    }

    fn handle_codex_model_catalog_field_submit(
        &mut self,
        row: Option<usize>,
        field: form::CodexModelCatalogField,
        raw: String,
    ) -> Action {
        let trimmed = raw.trim().to_string();
        if matches!(field, form::CodexModelCatalogField::Model) && trimmed.is_empty() {
            self.push_toast(
                texts::tui_toast_provider_add_missing_fields(),
                ToastKind::Warning,
            );
            self.overlay = Overlay::TextInput(TextInputState {
                title: texts::tui_codex_model_catalog().to_string(),
                prompt: codex_model_catalog_field_prompt(field).to_string(),
                input: TextInput::new(trimmed),
                submit: TextSubmit::CodexModelCatalogField { row, field },
            });
            return Action::None;
        }

        let Some(FormState::ProviderAdd(provider)) = self.form.as_mut() else {
            return Action::None;
        };
        provider.codex_model_catalog_field = field;
        provider.set_codex_model_catalog_field(row, field, &trimmed);
        Action::None
    }

    fn handle_openclaw_agents_runtime_submit(
        &mut self,
        field: OpenClawAgentsRuntimeField,
        raw: String,
        data: &UiData,
    ) -> Action {
        self.submit_openclaw_agents_runtime_popup_field(data, field, raw)
    }

    fn handle_openclaw_tools_rule_submit(
        &mut self,
        section: OpenClawToolsSection,
        row: Option<usize>,
        raw: String,
        data: &UiData,
    ) -> Action {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.push_toast(
                texts::tui_toast_openclaw_tools_rule_empty(),
                ToastKind::Warning,
            );
            return self.open_openclaw_tools_rule_editor(section, row, raw);
        }

        let value = trimmed.to_string();
        self.mutate_openclaw_tools_form(data, move |form| {
            form.upsert_rule(section, row, value);
        })
    }

    fn handle_webdav_username_submit(&mut self, raw: String) -> Action {
        if raw.is_empty() {
            self.push_toast(texts::tui_toast_webdav_username_empty(), ToastKind::Warning);
            self.overlay = Overlay::TextInput(TextInputState {
                title: texts::tui_webdav_jianguoyun_setup_title().to_string(),
                prompt: texts::tui_webdav_jianguoyun_username_prompt().to_string(),
                input: TextInput::new(""),
                submit: TextSubmit::WebDavJianguoyunUsername,
            });
            return Action::None;
        }

        self.webdav_quick_setup_username = Some(raw);
        self.overlay = Overlay::TextInput(TextInputState {
            title: texts::tui_webdav_jianguoyun_setup_title().to_string(),
            prompt: texts::tui_webdav_jianguoyun_app_password_prompt().to_string(),
            input: TextInput::new(""),
            submit: TextSubmit::WebDavJianguoyunPassword,
        });
        Action::None
    }

    fn handle_webdav_password_submit(&mut self, raw: String) -> Action {
        if raw.is_empty() {
            self.push_toast(texts::tui_toast_webdav_password_empty(), ToastKind::Warning);
            self.overlay = Overlay::TextInput(TextInputState {
                title: texts::tui_webdav_jianguoyun_setup_title().to_string(),
                prompt: texts::tui_webdav_jianguoyun_app_password_prompt().to_string(),
                input: TextInput::new(""),
                submit: TextSubmit::WebDavJianguoyunPassword,
            });
            return Action::None;
        }

        let username = self.webdav_quick_setup_username.take().unwrap_or_default();
        if username.trim().is_empty() {
            self.push_toast(texts::tui_toast_webdav_username_empty(), ToastKind::Warning);
            return Action::None;
        }

        Action::ConfigWebDavJianguoyunQuickSetup {
            username,
            password: raw,
        }
    }

    fn handle_settings_proxy_listen_address_submit(
        &mut self,
        data: &UiData,
        raw: String,
    ) -> Action {
        if data.proxy.running {
            self.push_toast(
                texts::tui_toast_proxy_settings_stop_proxy_before_edit_address(),
                ToastKind::Info,
            );
            return Action::None;
        }

        let trimmed = raw.trim().to_string();
        if !crate::cli::proxy_settings::is_valid_proxy_listen_address(&trimmed) {
            self.push_toast(
                texts::tui_toast_proxy_listen_address_invalid(),
                ToastKind::Warning,
            );
            self.overlay = Overlay::TextInput(TextInputState {
                title: texts::tui_settings_proxy_title().to_string(),
                prompt: texts::tui_settings_proxy_listen_address_prompt().to_string(),
                input: TextInput::new(trimmed),
                submit: TextSubmit::SettingsProxyListenAddress,
            });
            return Action::None;
        }

        Action::SetProxyListenAddress { address: trimmed }
    }

    fn handle_settings_proxy_listen_port_submit(&mut self, data: &UiData, raw: String) -> Action {
        if data.proxy.has_active_worker_for(&self.app_type) {
            self.push_toast(
                texts::tui_toast_proxy_settings_stop_app_route_before_edit_port(),
                ToastKind::Info,
            );
            return Action::None;
        }

        let trimmed = raw.trim().to_string();
        let Ok(port) = trimmed.parse::<u16>() else {
            self.push_toast(
                texts::tui_toast_proxy_listen_port_invalid(),
                ToastKind::Warning,
            );
            self.overlay = Overlay::TextInput(TextInputState {
                title: texts::tui_settings_proxy_title().to_string(),
                prompt: texts::tui_settings_proxy_listen_port_prompt().to_string(),
                input: TextInput::new(trimmed),
                submit: TextSubmit::SettingsProxyListenPort,
            });
            return Action::None;
        };

        if crate::cli::proxy_settings::validate_proxy_listen_port(port).is_err() {
            self.push_toast(
                texts::tui_toast_proxy_listen_port_invalid(),
                ToastKind::Warning,
            );
            self.overlay = Overlay::TextInput(TextInputState {
                title: texts::tui_settings_proxy_title().to_string(),
                prompt: texts::tui_settings_proxy_listen_port_prompt().to_string(),
                input: TextInput::new(trimmed),
                submit: TextSubmit::SettingsProxyListenPort,
            });
            return Action::None;
        }

        Action::SetProxyListenPort { port }
    }
}

fn codex_model_catalog_field_prompt(field: form::CodexModelCatalogField) -> &'static str {
    match field {
        form::CodexModelCatalogField::Model => texts::tui_codex_model_catalog_model_prompt(),
        form::CodexModelCatalogField::DisplayName => {
            texts::tui_codex_model_catalog_display_prompt()
        }
        form::CodexModelCatalogField::ContextWindow => {
            texts::tui_codex_model_catalog_context_prompt()
        }
        form::CodexModelCatalogField::ReasoningLevels => texts::tui_codex_reasoning_levels(),
        form::CodexModelCatalogField::DefaultReasoningLevel => {
            texts::tui_codex_default_reasoning_level()
        }
    }
}
