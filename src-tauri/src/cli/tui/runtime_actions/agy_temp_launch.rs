use std::ffi::OsString;
use std::path::Path;

use crate::app_config::AppType;
use crate::cli::agy_temp_launch::{
    ensure_temp_launch_supported, exec_prepared_agy, prepare_launch, PreparedAgyLaunch,
};
use crate::cli::i18n::texts;
use crate::error::AppError;
use crate::provider::Provider;

use super::super::app::ToastKind;
use super::super::terminal::TuiTerminal;
use super::RuntimeActionContext;

pub(super) fn launch(ctx: &mut RuntimeActionContext<'_>, id: String) -> Result<(), AppError> {
    launch_with(
        ctx,
        id,
        &std::env::temp_dir(),
        ensure_temp_launch_supported,
        prepare_launch,
        handoff_to_agy,
    )
}

fn launch_with<Support, Prepare, Handoff>(
    ctx: &mut RuntimeActionContext<'_>,
    id: String,
    temp_dir: &Path,
    ensure_supported: Support,
    prepare: Prepare,
    handoff: Handoff,
) -> Result<(), AppError>
where
    Support: FnOnce() -> Result<(), AppError>,
    Prepare: FnOnce(&Provider, &Path) -> Result<PreparedAgyLaunch, AppError>,
    Handoff: FnOnce(&mut TuiTerminal, &PreparedAgyLaunch) -> Result<(), AppError>,
{
    if !matches!(ctx.app.app_type, AppType::Agy) {
        return Ok(());
    }

    if let Err(err) = try_launch_with(ctx, &id, temp_dir, ensure_supported, prepare, handoff) {
        ctx.app.push_toast(
            texts::tui_temp_launch_failed(&err.to_string()),
            ToastKind::Error,
        );
    }
    Ok(())
}

fn handoff_to_agy(
    terminal: &mut TuiTerminal,
    prepared: &PreparedAgyLaunch,
) -> Result<(), AppError> {
    let native_args = Vec::<OsString>::new();
    terminal.with_terminal_restored_for_handoff(|| exec_prepared_agy(prepared, &native_args))
}

fn try_launch_with<Support, Prepare, Handoff>(
    ctx: &mut RuntimeActionContext<'_>,
    id: &str,
    temp_dir: &Path,
    ensure_supported: Support,
    prepare: Prepare,
    handoff: Handoff,
) -> Result<(), AppError>
where
    Support: FnOnce() -> Result<(), AppError>,
    Prepare: FnOnce(&Provider, &Path) -> Result<PreparedAgyLaunch, AppError>,
    Handoff: FnOnce(&mut TuiTerminal, &PreparedAgyLaunch) -> Result<(), AppError>,
{
    ensure_supported()?;

    let provider = ctx
        .data
        .providers
        .rows
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.provider.clone())
        .ok_or_else(|| {
            AppError::localized(
                "agy.temp_launch_provider_not_found",
                format!("未找到选中的供应商: {id}"),
                format!("Selected provider not found: {id}"),
            )
        })?;
    let prepared = prepare(&provider, temp_dir)?;
    let handoff_result = handoff(ctx.terminal, &prepared);
    let cleanup_result = prepared.cleanup_dir();

    match (handoff_result, cleanup_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(cleanup_err)) => Err(cleanup_err),
        (Err(err), Ok(())) => Err(err),
        (Err(err), Err(cleanup_err)) => Err(AppError::localized(
            "agy.temp_launch_cleanup_failed",
            format!("启动 Antigravity 失败: {err}；同时清理临时配置目录失败: {cleanup_err}"),
            format!(
                "Failed to launch Antigravity: {err}; also failed to remove the temporary config directory: {cleanup_err}"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::AppType;
    use crate::cli::agy_temp_launch::prepare_launch_with;
    use crate::cli::tui::app::{App, ToastKind};
    use crate::cli::tui::data::{ProviderRow, ProvidersSnapshot, UiData};
    use crate::cli::tui::runtime_systems::RequestTracker;
    use crate::provider::Provider;
    use serde_json::json;
    use std::cell::Cell;
    use std::path::PathBuf;
    use tempfile::TempDir;

    struct LaunchFixture {
        terminal: TuiTerminal,
        app: App,
        data: UiData,
        proxy_loading: RequestTracker,
        webdav_loading: RequestTracker,
        update_check: RequestTracker,
    }

    impl LaunchFixture {
        fn new(app_type: AppType, current_id: &str, rows: Vec<ProviderRow>) -> Self {
            Self {
                terminal: TuiTerminal::new_for_test().expect("create test terminal"),
                app: App::new(Some(app_type)),
                data: UiData {
                    providers: ProvidersSnapshot {
                        current_id: current_id.to_string(),
                        rows,
                        live_ids: Default::default(),
                        pi_membership_unknown: false,
                        loading: false,
                    },
                    ..UiData::default()
                },
                proxy_loading: RequestTracker::default(),
                webdav_loading: RequestTracker::default(),
                update_check: RequestTracker::default(),
            }
        }

        fn ctx(&mut self) -> RuntimeActionContext<'_> {
            RuntimeActionContext {
                terminal: &mut self.terminal,
                app: &mut self.app,
                data: &mut self.data,
                speedtest_req_tx: None,
                stream_check_req_tx: None,
                skills_req_tx: None,
                proxy_req_tx: None,
                proxy_loading: &mut self.proxy_loading,
                local_env_req_tx: None,
                session_req_tx: None,
                webdav_req_tx: None,
                webdav_loading: &mut self.webdav_loading,
                update_req_tx: None,
                update_check: &mut self.update_check,
                model_fetch_req_tx: None,
                managed_auth_req_tx: None,
            }
        }
    }

    fn provider_row(id: &str) -> ProviderRow {
        ProviderRow {
            id: id.to_string(),
            provider: Provider::with_id(
                id.to_string(),
                format!("Provider {id}"),
                json!({
                    "env": {
                        "GEMINI_API_KEY": "sk-agy-candidate",
                        "GOOGLE_GEMINI_BASE_URL": "https://relay.example.com"
                    },
                    "gateway": {
                        "wireProtocol": "genai"
                    }
                }),
                None,
            ),
            api_url: Some("https://relay.example.com".to_string()),
            is_current: false,
            is_in_config: true,
            is_saved: true,
            is_default_model: false,
            primary_model_id: None,
            default_model_id: None,
        }
    }

    #[test]
    fn launch_failure_does_not_switch_current_provider_and_surfaces_a_toast() {
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut fixture = LaunchFixture::new(
            AppType::Agy,
            "current",
            vec![provider_row("current"), provider_row("candidate")],
        );
        let captured_dir = std::cell::RefCell::new(None::<PathBuf>);

        launch_with(
            &mut fixture.ctx(),
            "candidate".to_string(),
            temp_dir.path(),
            ensure_temp_launch_supported,
            |provider, temp_dir| {
                prepare_launch_with(provider, temp_dir, || Ok(PathBuf::from("/usr/bin/agy")))
            },
            |_, prepared| {
                captured_dir.replace(Some(prepared.gemini_dir.clone()));
                Err(AppError::Message("launch exploded".to_string()))
            },
        )
        .expect("launch failure should stay in TUI");

        assert_eq!(fixture.data.providers.current_id, "current");
        assert!(matches!(
            fixture.app.toast.as_ref(),
            Some(toast)
                if toast.kind == ToastKind::Error
                    && toast.message == texts::tui_temp_launch_failed("launch exploded")
        ));
        let gemini_dir = captured_dir.into_inner().expect("captured dir");
        assert!(!gemini_dir.exists());
    }

    #[test]
    fn non_agy_runtime_launch_is_ignored_before_handoff() {
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut fixture =
            LaunchFixture::new(AppType::Claude, "current", vec![provider_row("candidate")]);
        let called = Cell::new(false);

        launch_with(
            &mut fixture.ctx(),
            "candidate".to_string(),
            temp_dir.path(),
            || {
                called.set(true);
                Ok(())
            },
            |provider, temp_dir| {
                prepare_launch_with(provider, temp_dir, || Ok(PathBuf::from("/usr/bin/agy")))
            },
            |_, _| Ok(()),
        )
        .expect("non-agy ignored");

        assert!(!called.get());
        assert!(fixture.app.toast.is_none());
    }

    #[test]
    fn unsupported_platform_surfaces_toast_without_writing_temp_files() {
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut fixture =
            LaunchFixture::new(AppType::Agy, "current", vec![provider_row("candidate")]);
        let prepared_called = Cell::new(false);

        launch_with(
            &mut fixture.ctx(),
            "candidate".to_string(),
            temp_dir.path(),
            || {
                Err(AppError::localized(
                    "agy.unsupported",
                    "不支持",
                    "Unsupported",
                ))
            },
            |provider, temp_dir| {
                prepared_called.set(true);
                prepare_launch_with(provider, temp_dir, || Ok(PathBuf::from("/usr/bin/agy")))
            },
            |_, _| Ok(()),
        )
        .expect("unsupported error becomes toast");

        assert!(!prepared_called.get());
        assert!(matches!(
            fixture.app.toast.as_ref(),
            Some(toast) if toast.kind == ToastKind::Error
        ));
    }
}
