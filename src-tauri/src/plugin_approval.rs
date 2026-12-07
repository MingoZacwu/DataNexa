use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::Mutex;

use crate::plugin_access::{AuthorizationPrompt, GrantUpdate, PluginGrant};
use crate::state::AppState;

pub(crate) const WINDOW_LABEL: &str = "plugin-approval";

#[derive(Default)]
pub(crate) struct ApprovalWindows(pub(crate) Mutex<()>, StdMutex<Option<String>>);

fn bound_id(handle: &AppHandle) -> Option<String> {
    handle.state::<ApprovalWindows>().1.lock().ok()?.clone()
}

pub(crate) fn busy(app: &AppState) -> bool {
    app.app_handle.as_ref().is_some_and(|handle| {
        [
            crate::write_approval::WINDOW_LABEL,
            crate::write_approval::PREVIEW_WINDOW_LABEL,
        ]
        .iter()
        .any(|label| handle.get_webview_window(label).is_some())
    })
}

pub(crate) fn is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(WINDOW_LABEL)
        .is_some_and(|window| window.is_visible().unwrap_or(true))
}

pub(crate) async fn present(app: &Arc<AppState>, id: &str) -> Result<(), ()> {
    let service = app.mcp_cancellation_token().await;
    let handle = app.app_handle.as_ref().ok_or(())?;
    let coordinator = handle.state::<ApprovalWindows>();
    let _window = coordinator.0.lock().await;
    if service.is_cancelled() || busy(app) || handle.get_webview_window(WINDOW_LABEL).is_some() {
        return Err(());
    }
    let prompt = app
        .plugin_access
        .pending()
        .filter(|p| p.authorization_id == id)
        .ok_or(())?;
    let dev_url = handle.config().build.dev_url.clone();
    *coordinator.1.lock().map_err(|_| ())? = Some(id.to_owned());
    let result =
        WebviewWindowBuilder::new(handle, WINDOW_LABEL, WebviewUrl::App("index.html".into()))
            .on_navigation(move |url| {
                crate::write_approval::trusted_window_url(url, dev_url.as_ref())
            })
            .title("DataNexa Plugin Access")
            .inner_size(640.0, 352.0)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .decorations(false)
            .transparent(true)
            .shadow(true)
            .visible(false)
            .center()
            .build();
    let window = match result {
        Ok(window) => window,
        Err(_) => {
            *coordinator.1.lock().map_err(|_| ())? = None;
            return Err(());
        }
    };

    let app = Arc::clone(app);
    let id = prompt.authorization_id;
    tauri::async_runtime::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_millis(200));
        let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            tokio::select! {
                _ = service.cancelled() => break,
                _ = ticks.tick() => {}
            }
            if app
                .plugin_access
                .pending()
                .is_none_or(|p| p.authorization_id != id)
            {
                break;
            }
            if window
                .app_handle()
                .get_webview_window(WINDOW_LABEL)
                .is_none()
            {
                app.plugin_access.cancel(&id);
                break;
            }
            if tokio::time::Instant::now() >= ready_deadline
                && !window.is_visible().unwrap_or(false)
            {
                app.plugin_access.cancel(&id);
                break;
            }
        }
        let handle = window.app_handle().clone();
        let coordinator = handle.state::<ApprovalWindows>();
        let _window = coordinator.0.lock().await;
        if bound_id(&handle).as_deref() != Some(&id) {
            return;
        }
        if let Err(error) = window.destroy() {
            // Never allow another authorization to reuse a stale WebView.
            crate::debug_log::warn(
                "plugin_api",
                format_args!("Unable to dismiss plugin approval: {error}"),
            );
        }
        if let Ok(mut bound) = coordinator.1.lock() {
            *bound = None;
        }
        crate::sync_dock_visibility(&handle);
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn get_plugin_approval(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<AuthorizationPrompt>, String> {
    crate::write_approval::validate_caller(&window, WINDOW_LABEL)?;
    let id = bound_id(window.app_handle());
    Ok(state
        .plugin_access
        .pending()
        .filter(|p| Some(&p.authorization_id) == id.as_ref()))
}

#[tauri::command]
pub(crate) async fn ready_plugin_approval(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<bool, String> {
    crate::write_approval::validate_caller(&window, WINDOW_LABEL)?;
    let id = bound_id(window.app_handle());
    if id.is_none()
        || state
            .plugin_access
            .pending()
            .is_none_or(|p| Some(p.authorization_id) != id)
    {
        return Err("No pending plugin approval.".into());
    }
    let material = crate::apply_system_material(&window, None).unwrap_or(false);
    window
        .show()
        .map_err(|_| "Unable to show plugin approval.".to_string())?;
    crate::sync_dock_visibility(window.app_handle());
    window
        .set_focus()
        .map_err(|_| "Unable to focus plugin approval.".to_string())?;
    Ok(material)
}

#[tauri::command]
pub(crate) async fn decide_plugin_approval(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    authorization_id: String,
    allowed: bool,
) -> Result<(), String> {
    crate::write_approval::validate_caller(&window, WINDOW_LABEL)?;
    let _lifecycle = state.mcp_lifecycle.lock().await;
    if bound_id(window.app_handle()).as_deref() != Some(&authorization_id)
        || state.plugin_service_state().await != "ready"
        || !window.is_visible().unwrap_or(false)
    {
        return Err("Plugin approval is no longer available.".into());
    }
    state
        .plugin_access
        .decide(&authorization_id, allowed)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn drag_plugin_approval(window: WebviewWindow) -> Result<(), String> {
    crate::write_approval::validate_caller(&window, WINDOW_LABEL)?;
    window
        .start_dragging()
        .map_err(|_| "Unable to drag plugin approval.".to_string())
}

pub(crate) fn native_close_requested(handle: &AppHandle) {
    let state = handle.state::<Arc<AppState>>().inner().clone();
    if let Some(id) = bound_id(handle) {
        if let Err(error) = state.plugin_access.decide(&id, false) {
            if !matches!(
                error.code,
                "authorization_expired" | "authorization_not_ready"
            ) {
                crate::debug_log::warn(
                    "plugin_api",
                    format_args!("Plugin approval close (code={})", error.code),
                );
            }
        }
    } else if let Some(window) = handle.get_webview_window(WINDOW_LABEL) {
        if window.destroy().is_err() {
            crate::debug_log::warn(
                "plugin_api",
                format_args!("Unable to close stale plugin approval"),
            );
        }
    }
}

pub(crate) fn native_destroyed(handle: &AppHandle) {
    crate::sync_dock_visibility(handle);
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        if crate::write_approval::show_write_approval(&handle)
            .await
            .is_err()
        {
            crate::debug_log::warn(
                "plugin_api",
                format_args!("Unable to show a queued write approval"),
            );
        }
    });
}

#[tauri::command]
pub(crate) fn list_plugin_grants(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PluginGrant>, String> {
    crate::write_approval::validate_caller(&window, "main")?;
    state.plugin_access.list().map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) async fn update_plugin_grant(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    id: String,
    update: GrantUpdate,
) -> Result<(), String> {
    crate::write_approval::validate_caller(&window, "main")?;
    if !id.starts_with("plugin:") {
        return Err("not_found".into());
    }
    // Renaming changes attribution, not permissions or credential validity.
    if matches!(&update, GrantUpdate::Rename { .. }) {
        return state.plugin_access.update(&id, update).map_err(|e| e.to_string());
    }
    // Cancel first, then repeat under the configuration barrier so already
    // executing writes cannot commit against a newly revoked permission.
    state
        .writes
        .invalidate_token(&id)
        .await
        .map_err(|error| error.code)?;
    let _transaction = state.config_transaction.write().await;
    state
        .writes
        .invalidate_token(&id)
        .await
        .map_err(|error| error.code)?;
    let config = state.config.read().await;
    match &update {
        GrantUpdate::SetConnection { connection_id, .. }
        | GrantUpdate::SetWrite { connection_id, .. }
            if !config
                .connections
                .iter()
                .any(|connection| &connection.id == connection_id) =>
        {
            return Err("not_found".into())
        }
        GrantUpdate::SetTool { tool_name, .. } if !crate::config::is_known_tool(tool_name) => {
            return Err("invalid_request".into())
        }
        _ => {}
    }
    drop(config);
    state
        .plugin_access
        .update(&id, update)
        .map_err(|e| e.to_string())
}
