use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tokio::sync::Mutex;

use crate::audit::AuditActor;
use crate::state::AppState;

pub const WINDOW_LABEL: &str = "security-alert";
const CHANGED_EVENT: &str = "security-alert-changed";
pub const MAIN_NAVIGATE_EVENT: &str = "main-navigate";

const WINDOW_WIDTH: f64 = 376.0;
const WINDOW_HEIGHT: f64 = 138.0;
const EDGE_MARGIN: f64 = 16.0;
const READY_TIMEOUT: Duration = Duration::from_secs(10);
const SQL_PREVIEW_MAX_CHARS: usize = 220;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecurityAlertKind {
    SqlBlocked,
    CircuitBreaker,
}

#[derive(Debug, Clone, Serialize)]
pub struct SecurityAlertDto {
    pub revision: u64,
    pub kind: SecurityAlertKind,
    pub language: String,
    pub actor_name: Option<String>,
    pub connection_name: Option<String>,
    pub sql: Option<String>,
    pub count: u32,
    pub window_minutes: Option<u32>,
    pub threshold: Option<u32>,
    pub audit_id: Option<String>,
    pub token_id: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MainNavigationPayload {
    pub view: String,
    pub audit_id: Option<String>,
    pub token_id: Option<String>,
}

#[derive(Default)]
pub struct PendingMainNavigation(StdMutex<Option<MainNavigationPayload>>);

impl PendingMainNavigation {
    pub fn set(&self, payload: MainNavigationPayload) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = Some(payload);
        }
    }

    pub fn take(&self) -> Option<MainNavigationPayload> {
        self.0.lock().ok().and_then(|mut guard| guard.take())
    }
}

#[derive(Default)]
pub struct SecurityAlertState {
    session: Mutex<AlertSession>,
}

#[derive(Default)]
struct AlertSession {
    current: Option<SecurityAlertDto>,
    revision: u64,
    // Alert revisions change on aggregation, but the ready deadline belongs to the window.
    window_generation: u64,
    ready: bool,
    closing: bool,
    window_open: bool,
}

pub(crate) fn apply_alert_material(
    window: &WebviewWindow,
    dark: Option<bool>,
) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        let effective_dark =
            dark.unwrap_or_else(|| matches!(window.theme(), Ok(tauri::Theme::Dark)));
        let tint = if effective_dark {
            (17, 22, 31, 175)
        } else {
            (248, 251, 255, 185)
        };
        if let Err(error) = window_vibrancy::apply_acrylic(window, Some(tint)) {
            crate::debug_log::warn(
                "security_alert",
                format_args!(
                    "Windows Acrylic unavailable for security alert, falling back to CSS glass: {error}"
                ),
            );
            let _ = window_vibrancy::clear_acrylic(window);
            let _ = window.set_shadow(true);
            return Ok(false);
        }
        let _ = window.set_shadow(true);
        crate::debug_log::info(
            "security_alert",
            format_args!("applied Windows Acrylic material for security alert (dark={effective_dark})"),
        );
        return Ok(true);
    }

    #[cfg(target_os = "macos")]
    {
        let _ = dark;
        window_vibrancy::apply_vibrancy(
            window,
            window_vibrancy::NSVisualEffectMaterial::HudWindow,
            Some(window_vibrancy::NSVisualEffectState::Active),
            Some(12.0),
        )
        .map_err(|error| error.to_string())?;
        return Ok(true);
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (window, dark);
        Ok(false)
    }
}

fn compute_corner_position(app: &AppHandle) -> Option<(PhysicalPosition<i32>, (f64, f64))> {
    let monitor = app
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| app.available_monitors().ok()?.into_iter().next())?;
    let scale = monitor.scale_factor().max(0.5);
    let area = monitor.work_area();
    let win_w = (WINDOW_WIDTH * scale).round() as i32;
    let win_h = (WINDOW_HEIGHT * scale).round() as i32;
    let margin = (EDGE_MARGIN * scale).round() as i32;

    let left = area.position.x;
    let top = area.position.y;
    let width = area.size.width as i32;
    let height = area.size.height as i32;

    let phys_x = (left + width - win_w - margin).max(left);
    #[cfg(target_os = "macos")]
    let phys_y = (top + margin).min((top + height - win_h).max(top));
    #[cfg(not(target_os = "macos"))]
    let phys_y = (top + height - win_h - margin).max(top);

    let logical = (phys_x as f64 / scale, phys_y as f64 / scale);
    crate::debug_log::info(
        "security_alert",
        format_args!(
            "computed alert corner: work_area=({left},{top},{width}x{height}) scale={scale:.2} phys=({phys_x},{phys_y}) logical=({:.1},{:.1})",
            logical.0, logical.1
        ),
    );
    Some((PhysicalPosition::new(phys_x, phys_y), logical))
}

fn build_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    let dev_url = app.config().build.dev_url.clone();
    let mut builder =
        WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::App("index.html".into()))
            .on_navigation(move |url| {
                let trusted = crate::write_approval::trusted_window_url(url, dev_url.as_ref());
                if !trusted {
                    crate::debug_log::warn(
                        "security_alert",
                        format_args!("Blocked an untrusted navigation in the security alert window"),
                    );
                }
                trusted
            })
            .on_page_load(|_window, payload| {
                crate::debug_log::info(
                    "security_alert",
                    format_args!("security alert webview page load: {:?}", payload.event()),
                );
            })
            .title("DataNexa Security Alert")
            .inner_size(WINDOW_WIDTH, WINDOW_HEIGHT)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .decorations(false)
            .transparent(true)
            .shadow(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false);

    if let Some((_, (lx, ly))) = compute_corner_position(app) {
        builder = builder.position(lx, ly);
    }

    builder
        .build()
        .map_err(|error| format!("Unable to create security alert window: {error}"))
}

fn compact_sql_preview(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let prefix: String = chars.by_ref().take(SQL_PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

async fn resolve_actor_name(app: &Arc<AppState>, actor: &AuditActor) -> Option<String> {
    match actor.source {
        "plugin_api" => {
            let id = actor.token_id.as_deref()?;
            let grant = app.plugin_access.get(id)?;
            Some(format!("{} / {}", grant.agent_name, grant.plugin_name))
        }
        "token" => {
            let id = actor.token_id.as_deref()?;
            let tokens = app.access.list().await.ok()?;
            tokens.into_iter().find(|t| t.id == id).map(|t| t.name)
        }
        _ => None,
    }
}

async fn resolve_token_name(app: &Arc<AppState>, token_id: &str) -> Option<String> {
    if token_id.starts_with("plugin:") {
        let grant = app.plugin_access.get(token_id)?;
        return Some(format!("{} / {}", grant.agent_name, grant.plugin_name));
    }
    let tokens = app.access.list().await.ok()?;
    tokens.into_iter().find(|t| t.id == token_id).map(|t| t.name)
}

async fn is_enabled_and_language(app: &Arc<AppState>) -> Option<String> {
    let config = app.config.read().await;
    if !config.settings.security_alert_popup_enabled {
        return None;
    }
    Some(config.settings.language.clone())
}

pub async fn notify_sql_blocked(
    app: Arc<AppState>,
    actor: AuditActor,
    connection_name: Option<String>,
    sql: String,
    audit_id: Option<String>,
) {
    let Some(language) = is_enabled_and_language(&app).await else {
        return;
    };
    let Some(handle) = app.app_handle.clone() else {
        return;
    };
    let actor_name = resolve_actor_name(&app, &actor).await;
    let sql_preview = compact_sql_preview(&sql);
    let token_id = actor.token_id.clone();

    present_alert(
        &handle,
        SecurityAlertKind::SqlBlocked,
        language,
        actor_name,
        connection_name,
        Some(sql_preview),
        None,
        None,
        None,
        audit_id,
        token_id,
    )
    .await;
}

pub async fn notify_circuit_breaker(
    app: Arc<AppState>,
    token_id: String,
    window_minutes: u32,
    threshold: u32,
    count: u64,
    audit_id: Option<String>,
) {
    let Some(language) = is_enabled_and_language(&app).await else {
        return;
    };
    let Some(handle) = app.app_handle.clone() else {
        return;
    };
    let actor_name = resolve_token_name(&app, &token_id).await;
    let clamped_count = count.min(u32::MAX as u64) as u32;

    present_alert(
        &handle,
        SecurityAlertKind::CircuitBreaker,
        language,
        actor_name,
        None,
        None,
        Some(clamped_count),
        Some(window_minutes),
        Some(threshold),
        audit_id,
        Some(token_id),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn present_alert(
    app: &AppHandle,
    kind: SecurityAlertKind,
    language: String,
    actor_name: Option<String>,
    connection_name: Option<String>,
    sql: Option<String>,
    explicit_count: Option<u32>,
    window_minutes: Option<u32>,
    threshold: Option<u32>,
    audit_id: Option<String>,
    token_id: Option<String>,
) {
    let Some(alert_state) = app.try_state::<SecurityAlertState>() else {
        return;
    };
    let mut session = alert_state.session.lock().await;

    let count = match (&kind, &session.current) {
        // Aggregate rapid consecutive SQL blocks into a single toast instead of
        // spawning multiple overlapping windows.
        (SecurityAlertKind::SqlBlocked, Some(prev))
            if session.window_open && !session.closing && prev.kind == SecurityAlertKind::SqlBlocked =>
        {
            prev.count.saturating_add(1)
        }
        // Keep a circuit breaker alert visible if a stray SQL block arrives
        // immediately after the breaker tripped for the same token.
        (SecurityAlertKind::SqlBlocked, Some(prev))
            if session.window_open
                && !session.closing
                && prev.kind == SecurityAlertKind::CircuitBreaker
                && prev.token_id.is_some()
                && prev.token_id == token_id =>
        {
            return;
        }
        _ => explicit_count.unwrap_or(1),
    };

    session.revision = session.revision.saturating_add(1);
    let duration_ms = match kind {
        SecurityAlertKind::SqlBlocked => 5_000,
        SecurityAlertKind::CircuitBreaker => 8_000,
    };
    let dto = SecurityAlertDto {
        revision: session.revision,
        kind,
        language,
        actor_name,
        connection_name,
        sql,
        count,
        window_minutes,
        threshold,
        audit_id,
        token_id,
        duration_ms,
    };
    session.current = Some(dto.clone());

    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        if session.window_open && !session.closing {
            if let Some((phys, _)) = compute_corner_position(app) {
                let _ = window.set_position(phys);
            }
            if session.ready {
                let _ = window.show();
                let _ = window.set_always_on_top(false);
                let _ = window.set_always_on_top(true);
            }
            crate::debug_log::info(
                "security_alert",
                format_args!(
                    "updated existing security alert window (rev={}, kind={:?}, count={}, ready={})",
                    dto.revision, dto.kind, dto.count, session.ready
                ),
            );
            let _ = app.emit_to(WINDOW_LABEL, CHANGED_EVENT, dto);
            return;
        }
        // Previous window is mid-close; force destroy before rebuilding cleanly.
        let _ = window.destroy();
    }

    session.ready = false;
    session.closing = false;
    match build_window(app) {
        Ok(_) => {
            session.window_open = true;
            session.window_generation = session.window_generation.wrapping_add(1);
            let generation = session.window_generation;
            crate::debug_log::info(
                "security_alert",
                format_args!(
                    "created security alert window (rev={}, kind={:?}, count={})",
                    dto.revision, dto.kind, dto.count
                ),
            );
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(READY_TIMEOUT).await;
                recover_unready_window(&app_clone, generation).await;
            });
        }
        Err(error) => {
            session.window_open = false;
            session.current = None;
            crate::debug_log::warn(
                "security_alert",
                format_args!("failed to open security alert window: {error}"),
            );
        }
    }
}

async fn recover_unready_window(app: &AppHandle, generation: u64) {
    let Some(alert_state) = app.try_state::<SecurityAlertState>() else {
        return;
    };
    let mut session = alert_state.session.lock().await;
    if session.window_generation != generation || session.ready || !session.window_open {
        return;
    }
    crate::debug_log::warn(
        "security_alert",
        format_args!(
            "security alert window timed out before ready (rev={}), destroying",
            session.revision
        ),
    );
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.destroy();
    }
    session.window_open = false;
    session.closing = false;
    session.current = None;
}

pub async fn dismiss_if_open(app: &AppHandle) {
    let Some(alert_state) = app.try_state::<SecurityAlertState>() else {
        return;
    };
    let mut session = alert_state.session.lock().await;
    session.current = None;
    session.ready = false;
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        session.closing = true;
        let _ = window.destroy();
    }
    session.window_open = false;
    session.closing = false;
}

pub fn native_close_requested(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        dismiss_if_open(&app).await;
    });
}

pub fn native_destroyed(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(alert_state) = app.try_state::<SecurityAlertState>() else {
            return;
        };
        let mut session = alert_state.session.lock().await;
        // Tauri removes the destroyed window before emitting the run event. A
        // window now registered under this label is a replacement; leave it alone.
        if app.get_webview_window(WINDOW_LABEL).is_some() {
            return;
        }
        session.window_open = false;
        session.ready = false;
        session.closing = false;
        session.current = None;
    });
}

#[tauri::command]
pub async fn get_security_alert(
    window: WebviewWindow,
    state: State<'_, SecurityAlertState>,
) -> Result<Option<SecurityAlertDto>, String> {
    if let Err(error) = crate::write_approval::validate_caller(&window, WINDOW_LABEL) {
        crate::debug_log::warn(
            "security_alert",
            format_args!("get_security_alert caller rejected: {error}"),
        );
        return Err(error);
    }
    let session = state.session.lock().await;
    crate::debug_log::info(
        "security_alert",
        format_args!(
            "get_security_alert served (has_current={}, rev={})",
            session.current.is_some(),
            session.revision
        ),
    );
    Ok(session.current.clone())
}

#[tauri::command]
pub async fn ready_security_alert(
    window: WebviewWindow,
    state: State<'_, SecurityAlertState>,
) -> Result<(), String> {
    if let Err(error) = crate::write_approval::validate_caller(&window, WINDOW_LABEL) {
        crate::debug_log::warn(
            "security_alert",
            format_args!("ready_security_alert caller rejected: {error}"),
        );
        return Err(error);
    }
    let mut session = state.session.lock().await;
    if session.closing || session.current.is_none() {
        crate::debug_log::info(
            "security_alert",
            format_args!(
                "ready_security_alert skipped (closing={}, has_current={}, rev={})",
                session.closing,
                session.current.is_some(),
                session.revision
            ),
        );
        return Ok(());
    }
    if let Some((phys, _)) = compute_corner_position(window.app_handle()) {
        let _ = window.set_position(phys);
    }
    // Never call set_focus(): this notification must stay non-intrusive.
    // Re-assert always_on_top after show() so SW_SHOWNOACTIVATE surfaces above
    // the active foreground window on Windows.
    window
        .show()
        .map_err(|error| {
            crate::debug_log::warn(
                "security_alert",
                format_args!("unable to show security alert window: {error}"),
            );
            "Unable to show the security alert window.".to_string()
        })?;
    session.ready = true;
    let _ = window.set_always_on_top(true);
    crate::debug_log::info(
        "security_alert",
        format_args!("security alert window shown (rev={})", session.revision),
    );
    Ok(())
}

#[tauri::command]
pub async fn close_security_alert(
    window: WebviewWindow,
    state: State<'_, SecurityAlertState>,
) -> Result<(), String> {
    if let Err(error) = crate::write_approval::validate_caller(&window, WINDOW_LABEL) {
        crate::debug_log::warn(
            "security_alert",
            format_args!("close_security_alert caller rejected: {error}"),
        );
        return Err(error);
    }
    let mut session = state.session.lock().await;
    crate::debug_log::info(
        "security_alert",
        format_args!(
            "close_security_alert requested (closing={}, rev={})",
            session.closing, session.revision
        ),
    );
    if session.closing {
        return Ok(());
    }
    session.closing = true;
    session.ready = false;
    session.current = None;
    session.window_open = false;
    let _ = window.destroy();
    Ok(())
}

#[tauri::command]
pub async fn open_security_alert_target(
    window: WebviewWindow,
    target: String,
    audit_id: Option<String>,
    token_id: Option<String>,
    state: State<'_, SecurityAlertState>,
) -> Result<(), String> {
    crate::write_approval::validate_caller(&window, WINDOW_LABEL)?;
    let view = match target.as_str() {
        "audit" => "audit".to_string(),
        "access" => "access".to_string(),
        _ => return Err("Unsupported navigation target.".to_string()),
    };
    let payload = MainNavigationPayload {
        view,
        audit_id,
        token_id,
    };
    let app = window.app_handle().clone();
    if let Some(pending) = app.try_state::<PendingMainNavigation>() {
        pending.set(payload.clone());
    }
    crate::show_main_window(&app);
    // If the main window is already alive, notify it immediately; if it is
    // being rebuilt from lightweight mode, it will consume PendingMainNavigation
    // on mount via `take_pending_navigation`.
    let _ = app.emit_to("main", MAIN_NAVIGATE_EVENT, payload);

    let mut session = state.session.lock().await;
    session.closing = true;
    session.ready = false;
    session.current = None;
    session.window_open = false;
    let _ = window.destroy();
    Ok(())
}

#[tauri::command]
pub fn take_pending_navigation(
    pending: State<'_, PendingMainNavigation>,
) -> Option<MainNavigationPayload> {
    pending.take()
}
