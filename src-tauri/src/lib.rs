mod access_control;
mod app_menu;
mod audit;
mod circuit_breaker;
mod commands;
mod config;
mod db;
mod debug_log;
mod github_accel;
mod i18n;
mod jdbc;
mod jdbc_runtime;
mod mcp;
mod plugin_access;
mod plugin_api;
mod plugin_approval;
mod plugin_tools;
mod policy;
mod security_alert;
mod startup;
mod state;
mod tool_execution;
mod transfer_crypto;
mod vault;
mod write;
mod write_approval;
mod write_catalog;
mod write_operations;

#[cfg(feature = "updater")]
mod updater;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use commands::{
    check_app_update, check_jdbc_runtime_update, check_jdbc_runtime_update_if_due,
    check_updates_if_due, clear_audit_events, clear_jdbc_cache, clear_legacy_audit_log,
    create_access_token, delete_access_token, delete_connection, delete_jdbc_driver,
    diagnose_connection, disable_all_connections, exit_app, export_connections, finish_onboarding,
    get_access_token_secret, get_app_snapshot, get_boot_status, get_jdbc_status,
    get_jdbc_storage_status, get_write_schemas, get_write_tables, hide_main_window,
    import_connections, import_jdbc_driver, inspect_connection_file, install_app_update,
    install_jdbc_driver, install_jdbc_runtime, log_frontend_event, minimize_main_window,
    open_config_directory, open_data_directory, open_debug_log_directory,
    open_github_acceleration_provider, open_project_changelog, open_project_help,
    open_project_homepage, open_project_issues, open_project_releases, open_project_site,
    policy_check, preview_connection_write_impact, remove_jdbc_runtime, rename_access_token,
    reset_corrupt_config, restart_app,
    retry_audit_migration, rotate_access_token, save_server_config, save_settings_config,
    save_write_configuration, set_access_token_enabled, set_connection_enabled,
    set_mcp_tool_enabled, set_token_connection_allowed, set_token_tool_allowed,
    set_token_write_allowed, set_window_material_theme, start_mcp_server, start_window_drag,
    stop_jdbc_driver_runtime, stop_mcp_server, test_connection, test_connection_input,
    upsert_connection,
};
use i18n::{backend_text, BackendText};
use state::AppState;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use write_approval::{
    close_write_approval, close_write_approval_preview, decide_write_approval, drag_write_approval,
    drag_write_approval_preview, get_write_approval, open_write_approval, preview_write_approval,
    ready_write_approval, ready_write_approval_preview,
};

const LIGHTWEIGHT_MODE_DELAY: Duration = Duration::from_secs(5 * 60);
pub(crate) const WRITE_DRAIN_TIMEOUT: Duration = Duration::from_secs(130);

#[derive(Default)]
struct ExitState {
    requested: AtomicBool,
    drained: AtomicBool,
}

pub async fn request_app_restart(app: &AppHandle) -> Result<(), String> {
    let exit_state = app.state::<ExitState>();
    if exit_state.requested.swap(true, Ordering::AcqRel) {
        return Err("An application exit or restart is already in progress.".to_string());
    }
    let state = app.state::<Arc<AppState>>().inner().clone();
    if !state.writes.drain(WRITE_DRAIN_TIMEOUT).await {
        // The restart is abandoned; admission must be re-opened or writes stay
        // closed for the rest of the session.
        state.writes.resume_admission();
        exit_state.requested.store(false, Ordering::Release);
        return Err("Restart blocked because writes have not safely drained.".to_string());
    }
    exit_state.drained.store(true, Ordering::Release);
    app.restart();
}

pub async fn request_app_exit(app: &AppHandle) {
    request_app_exit_with_code(app, 0).await;
}

async fn request_app_exit_with_code(app: &AppHandle, code: i32) {
    let exit_state = app.state::<ExitState>();
    if exit_state.requested.swap(true, Ordering::AcqRel) {
        return;
    }
    let state = app.state::<Arc<AppState>>().inner().clone();
    if state.writes.drain(WRITE_DRAIN_TIMEOUT).await {
        exit_state.drained.store(true, Ordering::Release);
        app.exit(code);
    } else {
        // Stays running after all; re-open write admission.
        state.writes.resume_admission();
        exit_state.requested.store(false, Ordering::Release);
        debug_log::warn(
            "startup",
            format_args!("Exit blocked because writes have not safely drained"),
        );
        show_main_window(app);
    }
}

#[allow(clippy::needless_return)]
pub(crate) fn apply_system_material(
    window: &WebviewWindow,
    dark: Option<bool>,
) -> Result<bool, String> {
    if window.label() == security_alert::WINDOW_LABEL {
        return security_alert::apply_alert_material(window, dark);
    }

    #[cfg(not(target_os = "windows"))]
    let _ = dark;

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = window;

    #[cfg(target_os = "windows")]
    {
        if let Err(error) = window_vibrancy::apply_mica(window, dark) {
            debug_log::warn(
                "window",
                format_args!(
                    "Windows Mica unavailable, using the standard CSS appearance: {error}"
                ),
            );
            let _ = window_vibrancy::clear_acrylic(window);
            let _ = window.set_shadow(true);
            return Ok(false);
        }
        let _ = window.set_shadow(true);
        return Ok(true);
    }

    #[cfg(target_os = "macos")]
    {
        // The approval windows round their content in CSS; the vibrancy view
        // behind the transparent sidebar must use the same radius or its
        // square corners show through the rounded window edge.
        let radius = matches!(
            window.label(),
            write_approval::WINDOW_LABEL | write_approval::PREVIEW_WINDOW_LABEL | plugin_approval::WINDOW_LABEL
        )
        .then_some(12.0);
        window_vibrancy::apply_vibrancy(
            window,
            window_vibrancy::NSVisualEffectMaterial::Sidebar,
            None,
            radius,
        )
        .map_err(|error| error.to_string())?;
        return Ok(true);
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    Ok(false)
}

#[derive(Default)]
struct MainWindowState {
    lifecycle: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    lightweight_active: AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayMcpStatus {
    Running,
    Stopped,
    Error,
}

fn tray_mcp_status(running: bool, startup_error: bool) -> TrayMcpStatus {
    if startup_error {
        TrayMcpStatus::Error
    } else if running {
        TrayMcpStatus::Running
    } else {
        TrayMcpStatus::Stopped
    }
}

fn tray_status_text(text: BackendText, status: TrayMcpStatus) -> &'static str {
    match status {
        TrayMcpStatus::Running => text.tray_mcp_status_running(),
        TrayMcpStatus::Stopped => text.tray_mcp_status_stopped(),
        TrayMcpStatus::Error => text.tray_mcp_status_error(),
    }
}

#[allow(clippy::needless_return)]
fn status_tray_icon(status: TrayMcpStatus) -> tauri::image::Image<'static> {
    #[cfg(target_os = "windows")]
    {
        let rgba = match status {
            TrayMcpStatus::Running => {
                include_bytes!("../../resources/tray/windows-running.rgba").to_vec()
            }
            TrayMcpStatus::Stopped => {
                include_bytes!("../../resources/tray/windows-stopped.rgba").to_vec()
            }
            TrayMcpStatus::Error => {
                include_bytes!("../../resources/tray/windows-error.rgba").to_vec()
            }
        };
        return tauri::image::Image::new_owned(rgba, 32, 32);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let mut rgba = include_bytes!("../../resources/trayicon.rgba").to_vec();
        if status == TrayMcpStatus::Running {
            // Explicit mirrored rows keep the triangular border pixel-perfect.
            let outer_right = [
                17, 19, 21, 23, 25, 27, 29, 30, 30, 29, 27, 25, 23, 21, 19, 17,
            ];
            for (row, right) in outer_right.into_iter().enumerate() {
                let y = 15 + row;
                for x in 16..=right {
                    let index = (y * 32 + x) * 4;
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 0]);
                }
            }
            let inner_right = [20, 22, 24, 26, 28, 28, 26, 24, 22, 20];
            for (row, right) in inner_right.into_iter().enumerate() {
                let y = 18 + row;
                for x in 19..=right {
                    let index = (y * 32 + x) * 4;
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        } else if status == TrayMcpStatus::Error {
            // Isolate a large warning triangle from the main template artwork.
            let outer_left = [
                22, 22, 21, 21, 20, 19, 19, 18, 17, 17, 16, 15, 15, 14, 14, 14,
            ];
            let outer_right = [
                23, 23, 24, 24, 25, 26, 26, 27, 28, 28, 29, 30, 30, 31, 31, 31,
            ];
            for (row, (left, right)) in outer_left.into_iter().zip(outer_right).enumerate() {
                let y = 15 + row;
                for x in left..=right {
                    let index = (y * 32 + x) * 4;
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 0]);
                }
            }
            let inner_left = [22, 22, 21, 21, 20, 20, 19, 18, 18, 17, 16, 16];
            let inner_right = [23, 23, 24, 24, 25, 25, 26, 27, 27, 28, 29, 29];
            for (row, (left, right)) in inner_left.into_iter().zip(inner_right).enumerate() {
                let y = 17 + row;
                for x in left..=right {
                    let index = (y * 32 + x) * 4;
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
            // Transparent cutouts create the exclamation mark in template mode.
            for y in 19..24 {
                for x in 22..24 {
                    let index = ((y * 32 + x) * 4) as usize;
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 0]);
                }
            }
            for y in 26..28 {
                for x in 22..24 {
                    let index = ((y * 32 + x) * 4) as usize;
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 0]);
                }
            }
        }
        tauri::image::Image::new_owned(rgba, 32, 32)
    }
}

fn refresh_tray_icon(
    app: &AppHandle,
    text: BackendText,
    running: bool,
    startup_error: bool,
) -> tauri::Result<()> {
    let status = tray_mcp_status(running, startup_error);
    if let Some(tray) = app.tray_by_id("main") {
        let icon = status_tray_icon(status);

        tray.set_icon_with_as_template(Some(icon), cfg!(target_os = "macos"))?;
        tray.set_tooltip(Some(format!(
            "DataNexa - {}",
            tray_status_text(text, status)
        )))?;
    }
    Ok(())
}

fn create_tray_menu(
    app: &AppHandle,
    text: BackendText,
    mcp_running: bool,
    startup_error: bool,
    audit_ready: bool,
) -> tauri::Result<Menu<tauri::Wry>> {
    let show_item = MenuItem::with_id(app, "show", text.tray_show(), true, None::<&str>)?;
    let mcp_item = CheckMenuItem::with_id(
        app,
        "toggle_mcp",
        text.tray_mcp_server(),
        audit_ready,
        mcp_running,
        None::<&str>,
    )?;
    let lightweight_active = app
        .try_state::<Arc<MainWindowState>>()
        .map(|state| state.lightweight_active.load(Ordering::Acquire))
        .unwrap_or(false);
    let lightweight_item = CheckMenuItem::with_id(
        app,
        "toggle_lightweight",
        text.tray_lightweight_mode(),
        true,
        lightweight_active,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let error_item = MenuItem::with_id(
        app,
        "mcp_error",
        text.tray_mcp_startup_error(),
        false,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(app, "quit", text.tray_quit(), true, None::<&str>)?;
    if startup_error {
        Menu::with_items(
            app,
            &[
                &show_item,
                &mcp_item,
                &lightweight_item,
                &separator,
                &error_item,
                &quit_item,
            ],
        )
    } else {
        Menu::with_items(
            app,
            &[
                &show_item,
                &mcp_item,
                &lightweight_item,
                &separator,
                &quit_item,
            ],
        )
    }
}

pub(crate) fn refresh_tray_menu(
    app: &AppHandle,
    text: BackendText,
    mcp_running: bool,
    startup_error: bool,
    audit_ready: bool,
) -> tauri::Result<()> {
    refresh_tray_icon(app, text, mcp_running, startup_error)?;
    if let Some(tray) = app.tray_by_id("main") {
        tray.set_menu(Some(create_tray_menu(
            app,
            text,
            mcp_running,
            startup_error,
            audit_ready,
        )?))?;
    }
    Ok(())
}

async fn refresh_tray_from_state(app: &AppHandle, state: &Arc<AppState>) -> tauri::Result<()> {
    let running = mcp::status(state).await.running;
    let startup_error = state.mcp.read().await.startup_error.is_some();
    let language = state.config.read().await.settings.language.clone();
    refresh_tray_menu(
        app,
        backend_text(&language),
        running,
        startup_error,
        state.audit.is_ready().await,
    )
}

fn reveal_main_window(window: &WebviewWindow) {
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

pub(crate) fn show_main_window(app: &AppHandle) {
    let _ = startup::set_app_in_dock(true);
    // The single-instance callback can fire before `setup` has managed the
    // application state, so never unwrap here: showing the existing window is
    // still the right behaviour, the state is only needed to rebuild it.
    let Some(app_state) = app
        .try_state::<Arc<AppState>>()
        .map(|state| state.inner().clone())
    else {
        if let Some(window) = app.get_webview_window("main") {
            reveal_main_window(&window);
        }
        return;
    };
    let Some(window_state) = app
        .try_state::<Arc<MainWindowState>>()
        .map(|state| state.inner().clone())
    else {
        if let Some(window) = app.get_webview_window("main") {
            reveal_main_window(&window);
        }
        return;
    };
    window_state.generation.fetch_add(1, Ordering::AcqRel);

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _lifecycle = window_state.lifecycle.lock().await;
        if !window_state.lightweight_active.load(Ordering::Acquire) {
            if let Some(window) = app.get_webview_window("main") {
                reveal_main_window(&window);
                return;
            }
        }

        for _ in 0..40 {
            if app.get_webview_window("main").is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        if app.get_webview_window("main").is_some() {
            debug_log::error(
                "window",
                format_args!(
                    "failed to recreate main window: previous window is still being destroyed"
                ),
            );
            return;
        }

        let Some(config) = app
            .config()
            .app
            .windows
            .iter()
            .find(|config| config.label == "main")
        else {
            debug_log::error(
                "window",
                format_args!("failed to recreate main window: main window config is missing"),
            );
            return;
        };

        match WebviewWindowBuilder::from_config(&app, config).and_then(|builder| builder.build()) {
            Ok(window) => {
                if let Err(error) = apply_system_material(&window, None) {
                    debug_log::error(
                        "window",
                        format_args!("failed to apply system window material: {error}"),
                    );
                }
                window_state
                    .lightweight_active
                    .store(false, Ordering::Release);
                debug_log::info(
                    "window",
                    format_args!("main window recreated from lightweight mode"),
                );
                reveal_main_window(&window);
                if let Err(error) = refresh_tray_from_state(&app, &app_state).await {
                    debug_log::error(
                        "window",
                        format_args!(
                            "failed to refresh tray after recreating main window: {error}"
                        ),
                    );
                }
            }
            Err(error) => debug_log::error(
                "window",
                format_args!("failed to recreate main window: {error}"),
            ),
        }
    });
}

async fn activate_lightweight_mode(app: AppHandle, generation: u64, automatic: bool) {
    let app_state = app.state::<Arc<AppState>>().inner().clone();
    let window_state = app.state::<Arc<MainWindowState>>().inner().clone();
    let _lifecycle = window_state.lifecycle.lock().await;
    if window_state.generation.load(Ordering::Acquire) != generation {
        return;
    }
    if automatic && !app_state.config.read().await.settings.auto_lightweight_mode {
        return;
    }
    if window_state.generation.load(Ordering::Acquire) != generation {
        return;
    }

    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
        sync_dock_visibility(&app);
        if let Err(error) = window.destroy() {
            debug_log::error(
                "lightweight",
                format_args!("failed to activate lightweight mode: {error}"),
            );
            return;
        }
    }

    window_state
        .lightweight_active
        .store(true, Ordering::Release);
    debug_log::info(
        "lightweight",
        format_args!("lightweight mode activated (automatic={automatic})"),
    );
    if let Err(error) = refresh_tray_from_state(&app, &app_state).await {
        debug_log::error(
            "lightweight",
            format_args!("failed to refresh tray after activating lightweight mode: {error}"),
        );
    }
}

fn request_lightweight_mode(app: &AppHandle, automatic: bool) {
    let state = app.state::<Arc<MainWindowState>>().inner().clone();
    let generation = state.generation.fetch_add(1, Ordering::AcqRel) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(activate_lightweight_mode(app, generation, automatic));
}

fn schedule_lightweight_mode(app: &AppHandle) {
    let app_state = app.state::<Arc<AppState>>().inner().clone();
    let window_state = app.state::<Arc<MainWindowState>>().inner().clone();
    let generation = window_state.generation.fetch_add(1, Ordering::AcqRel) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if !app_state.config.read().await.settings.auto_lightweight_mode {
            return;
        }
        tokio::time::sleep(LIGHTWEIGHT_MODE_DELAY).await;
        activate_lightweight_mode(app, generation, true).await;
    });
}

pub(crate) fn sync_dock_visibility(app: &AppHandle) {
    let app_for_check = app.clone();
    if app
        .run_on_main_thread(move || {
            let main_visible = app_for_check
                .get_webview_window("main")
                .is_some_and(|window| window.is_visible().unwrap_or(true));
            let approval_visible = write_approval::is_visible(&app_for_check) || plugin_approval::is_visible(&app_for_check);
            if startup::set_app_in_dock(main_visible || approval_visible).is_err() {
                debug_log::warn(
                    "window",
                    format_args!("Unable to synchronize application Dock visibility"),
                );
            }
        })
        .is_err()
    {
        debug_log::warn(
            "window",
            format_args!("Unable to schedule application Dock visibility update"),
        );
    }
}

pub(crate) fn hide_main_window_to_tray(window: &WebviewWindow) -> tauri::Result<()> {
    window.hide()?;
    sync_dock_visibility(window.app_handle());
    schedule_lightweight_mode(window.app_handle());
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init());

    #[cfg(feature = "updater")]
    let builder = builder.plugin({
        let updater = tauri_plugin_updater::Builder::new();
        #[cfg(target_os = "macos")]
        let updater = updater.target("darwin-universal");
        updater.build()
    });

    builder
        .setup(|app| {
            // Resolve the debug log directory before anything else so early
            // startup failures can be captured once the setting is applied.
            debug_log::init(app.handle());

            if let Some(window) = app.get_webview_window("main") {
                if let Err(error) = apply_system_material(&window, None) {
                    debug_log::error(
                        "window",
                        format_args!("failed to apply system window material: {error}"),
                    );
                }
            }

            let mut state = tauri::async_runtime::block_on(AppState::new(app.handle().clone()))?;
            let tray_text = backend_text(&state.config.get_mut().settings.language);
            // Tauri's default macOS menu is English-only and has no help entry;
            // replace it with one built from the app language at startup. It is
            // rebuilt from `save_settings_config` when the language changes.
            #[cfg(target_os = "macos")]
            if let Err(error) = app_menu::install(app.handle(), tray_text) {
                debug_log::error(
                    "menu",
                    format_args!("failed to install the application menu: {error}"),
                );
            }
            let state = Arc::new(state);
            // Honor the persisted debug logging preference from the very
            // beginning of the session.
            if state
                .config
                .try_read()
                .map(|config| config.settings.debug_logging_enabled)
                .unwrap_or(false)
            {
                debug_log::set_enabled(true);
            }
            debug_log::info(
                "startup",
                format_args!(
                    "DataNexa started (version={}, platform={})",
                    app.package_info().version,
                    std::env::consts::OS
                ),
            );
            app.manage(state);
            app.manage(Arc::new(MainWindowState::default()));
            app.manage(write_approval::ApprovalWindowState::default());
            app.manage(write_approval::PreviewWindowState::default());
            app.manage(plugin_approval::ApprovalWindows::default());
            app.manage(security_alert::SecurityAlertState::default());
            app.manage(security_alert::PendingMainNavigation::default());
            app.manage(ExitState::default());

            let tray_icon = status_tray_icon(TrayMcpStatus::Stopped);

            let tray_menu = create_tray_menu(app.handle(), tray_text, false, false, false)?;
            TrayIconBuilder::with_id("main")
                .icon(tray_icon)
                .icon_as_template(cfg!(target_os = "macos"))
                .tooltip("DataNexa")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            let state = app.state::<Arc<AppState>>().inner().clone();
            let config_failed = state.config_error().is_some();
            if !config_failed {
                let plugin_state = state.clone();
                tauri::async_runtime::spawn(async move { plugin_api::start(&plugin_state).await });
            }
            let autostart = std::env::args().any(|arg| arg == "--autostart");
            let login_launch = autostart || startup::launched_at_login();
            let (configured, auto_run_mcp, auto_lightweight_mode) = state
                .config
                .try_read()
                .map(|config| {
                    (
                        config.settings.auto_start_mcp,
                        config.settings.auto_run_mcp,
                        config.settings.auto_lightweight_mode,
                    )
                })
                .unwrap_or((false, false, false));
            // Reconcile the Run registry value with the persistent preference so
            // that manual reinstalls (which force uninstall-then-install on
            // Windows NSIS) do not leave the auto-start entry missing after
            // upgrade. Windows-only: macOS login items are owned by
            // launchd/SMAppService and are not affected by NSIS.
            //
            // Skipped while the configuration is unusable: the defaults would
            // read as "auto-start is off" and delete a preference the user
            // never touched.
            #[cfg(target_os = "windows")]
            if !config_failed {
                if configured {
                    if let Err(error) = startup::enable() {
                        debug_log::error(
                            "startup",
                            format_args!("failed to restore auto-start registry: {error}"),
                        );
                    }
                } else {
                    if let Err(error) = startup::disable() {
                        debug_log::error(
                            "startup",
                            format_args!("failed to clear auto-start registry: {error}"),
                        );
                    }
                }
            }
            let app_handle = app.handle().clone();
            let state_for_task = state.clone();
            tauri::async_runtime::spawn(async move {
                // With a broken configuration every setting below is a default,
                // so audit retention trimming and MCP auto-start would act on
                // guesses. The recovery screen owns the next step instead.
                if !config_failed {
                    let retention_days = state_for_task
                        .config
                        .read()
                        .await
                        .settings
                        .audit_retention_days;
                    let migration_result = state_for_task.audit.initialize(retention_days).await;
                    if let Err(error) = &migration_result {
                        debug_log::error(
                            "audit",
                            format_args!("audit log initialization failed: {error}"),
                        );
                    }
                    if migration_result.is_ok() && (configured || auto_run_mcp) {
                        let started = std::time::Instant::now();
                        if let Err(error) = mcp::start(state_for_task.clone()).await {
                            let reason = error.to_string();
                            state_for_task.mcp.write().await.startup_error = Some(reason.clone());
                            commands::record_startup_event(
                                &state_for_task,
                                "system.auto_start_mcp",
                                reason,
                                started.elapsed(),
                            )
                            .await;
                        }
                    }
                }
                let running = mcp::status(&state_for_task).await.running;
                let error = state_for_task.mcp.read().await.startup_error.is_some();
                let language = state_for_task.config.read().await.settings.language.clone();
                let ready = state_for_task.audit.is_ready().await;
                let _ =
                    refresh_tray_menu(&app_handle, backend_text(&language), running, error, ready);
            });
            // A login launch normally hides into the tray. While the config is
            // broken that would leave the user with no visible explanation, so
            // the recovery screen always wins.
            if login_launch && !config_failed {
                if auto_lightweight_mode {
                    request_lightweight_mode(app.handle(), true);
                } else if let Some(window) = app.get_webview_window("main") {
                    let _ = hide_main_window_to_tray(&window);
                }
            } else {
                show_main_window(app.handle());
            }

            // Update checks read `auto_check_updates` from the config, so they
            // must not run against defaults either.
            #[cfg(feature = "updater")]
            if !config_failed {
                updater::spawn_updater_task(app.handle().clone());
            }

            Ok(())
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => {
                show_main_window(app);
            }
            app_menu::HELP_DOCS_MENU_ID => {
                if let Err(error) =
                    tauri_plugin_opener::open_url(commands::HELP_DOCS_URL, None::<&str>)
                {
                    debug_log::error(
                        "menu",
                        format_args!("failed to open the help documentation: {error}"),
                    );
                }
            }
            "toggle_lightweight" => {
                let state = app.state::<Arc<MainWindowState>>();
                if state.lightweight_active.load(Ordering::Acquire) {
                    show_main_window(app);
                } else {
                    request_lightweight_mode(app, false);
                }
            }
            "toggle_mcp" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let state = app.state::<Arc<AppState>>().inner().clone();
                    let running = state.mcp.read().await.running;
                    let result = if running {
                        mcp::stop(state.clone()).await;
                        Ok(())
                    } else {
                        let started = std::time::Instant::now();
                        match mcp::start(state.clone()).await {
                            Ok(_) => Ok(()),
                            Err(error) => {
                                let reason = error.to_string();
                                commands::record_startup_event(
                                    &state,
                                    "system.start_mcp",
                                    reason,
                                    started.elapsed(),
                                )
                                .await;
                                Err(error)
                            }
                        }
                    };

                    if let Err(error) = result {
                        debug_log::error(
                            "tray",
                            format_args!("failed to toggle MCP server from tray: {error}"),
                        );
                    }

                    let running = mcp::status(&state).await.running;
                    let language = state.config.read().await.settings.language.clone();
                    let startup_error = state.mcp.read().await.startup_error.is_some();
                    if let Err(error) = refresh_tray_menu(
                        &app,
                        backend_text(&language),
                        running,
                        startup_error,
                        state.audit.is_ready().await,
                    ) {
                        debug_log::error(
                            "tray",
                            format_args!("failed to refresh tray menu: {error}"),
                        );
                    }
                });
            }
            "quit" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move { request_app_exit(&app).await });
            }
            _ => {}
        })
        .on_window_event(|window, event| {
            if window.label() == plugin_approval::WINDOW_LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    plugin_approval::native_close_requested(window.app_handle());
                }
                return;
            }
            if window.label() == write_approval::PREVIEW_WINDOW_LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    write_approval::native_preview_close_requested(window.app_handle());
                }
                return;
            }
            if window.label() == security_alert::WINDOW_LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    security_alert::native_close_requested(window.app_handle());
                }
                return;
            }
            if window.label() == write_approval::WINDOW_LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    write_approval::native_close_requested(window.app_handle());
                }
                return;
            }
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    if let Some(main_window) = window.app_handle().get_webview_window("main") {
                        if let Err(error) = hide_main_window_to_tray(&main_window) {
                            debug_log::error(
                                "window",
                                format_args!("failed to hide main window: {error}"),
                            );
                        }
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_snapshot,
            plugin_approval::get_plugin_approval,
            plugin_approval::ready_plugin_approval,
            plugin_approval::decide_plugin_approval,
            plugin_approval::drag_plugin_approval,
            plugin_approval::list_plugin_grants,
            plugin_approval::update_plugin_grant,
            security_alert::get_security_alert,
            security_alert::ready_security_alert,
            security_alert::close_security_alert,
            security_alert::open_security_alert_target,
            security_alert::take_pending_navigation,
            get_boot_status,
            finish_onboarding,
            reset_corrupt_config,
            open_config_directory,
            exit_app,
            restart_app,
            get_jdbc_status,
            install_jdbc_runtime,
            remove_jdbc_runtime,
            check_jdbc_runtime_update,
            check_jdbc_runtime_update_if_due,
            get_jdbc_storage_status,
            clear_jdbc_cache,
            stop_jdbc_driver_runtime,
            install_jdbc_driver,
            import_jdbc_driver,
            delete_jdbc_driver,
            create_access_token,
            rename_access_token,
            set_access_token_enabled,
            rotate_access_token,
            delete_access_token,
            get_access_token_secret,
            set_token_connection_allowed,
            set_token_tool_allowed,
            set_token_write_allowed,
            get_write_schemas,
            get_write_tables,
            save_write_configuration,
            open_write_approval,
            preview_write_approval,
            ready_write_approval_preview,
            close_write_approval_preview,
            drag_write_approval_preview,
            get_write_approval,
            decide_write_approval,
            ready_write_approval,
            close_write_approval,
            drag_write_approval,
            save_server_config,
            save_settings_config,
            log_frontend_event,
            open_debug_log_directory,
            export_connections,
            import_connections,
            inspect_connection_file,
            set_mcp_tool_enabled,
            set_window_material_theme,
            preview_connection_write_impact,
            upsert_connection,
            delete_connection,
            set_connection_enabled,
            disable_all_connections,
            clear_audit_events,
            retry_audit_migration,
            clear_legacy_audit_log,
            test_connection,
            test_connection_input,
            diagnose_connection,
            start_mcp_server,
            stop_mcp_server,
            minimize_main_window,
            hide_main_window,
            start_window_drag,
            open_data_directory,
            open_project_homepage,
            open_project_releases,
            open_project_site,
            open_project_issues,
            open_project_changelog,
            open_project_help,
            open_github_acceleration_provider,
            policy_check,
            check_updates_if_due,
            check_app_update,
            install_app_update
        ])
        .build(tauri::generate_context!())
        .expect("failed to build DataNexa")
        .run(|app, event| {
            if let tauri::RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } = &event
            {
                if label == write_approval::PREVIEW_WINDOW_LABEL {
                    write_approval::native_preview_destroyed(app);
                } else if label == write_approval::WINDOW_LABEL {
                    write_approval::native_destroyed(app);
                } else if label == plugin_approval::WINDOW_LABEL {
                    plugin_approval::native_destroyed(app);
                } else if label == security_alert::WINDOW_LABEL {
                    security_alert::native_destroyed(app);
                } else if label == "main" {
                    sync_dock_visibility(app);
                }
            }
            if let tauri::RunEvent::ExitRequested { code, api, .. } = &event {
                let drained = app
                    .try_state::<ExitState>()
                    .is_some_and(|state| state.drained.load(Ordering::Acquire));
                if drained {
                    debug_log::info("startup", format_args!("DataNexa exiting"));
                } else {
                    api.prevent_exit();
                    if let Some(code) = *code {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            request_app_exit_with_code(&app, code).await;
                        });
                    }
                }
            }

            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } = event
            {
                if !has_visible_windows {
                    show_main_window(app);
                }
            }

            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tests {
    use super::{tray_mcp_status, TrayMcpStatus};

    #[test]
    fn startup_error_has_priority_over_running() {
        assert_eq!(tray_mcp_status(true, true), TrayMcpStatus::Error);
    }

    #[test]
    fn running_and_stopped_states_are_distinct() {
        assert_eq!(tray_mcp_status(true, false), TrayMcpStatus::Running);
        assert_eq!(tray_mcp_status(false, false), TrayMcpStatus::Stopped);
    }
}
