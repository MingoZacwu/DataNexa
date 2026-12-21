use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::audit::AuditStatus;
use crate::config::{
    clamp_with_log, default_max_result_bytes, default_port, is_known_tool, is_write_tool,
    set_tool_enabled, AppConfig, ConfigLoadFailure, ConnectionConfig, DbKind, ServerConfig,
    SettingsConfig, WriteTable,
};
use crate::db::ConnectionDiagnostics;
use crate::debug_log;
use crate::i18n::{backend_text, BackendText, ConnectionDiagnosticText};
use crate::jdbc::{
    ImportJdbcDriverInput, InstallJdbcDriverInput, JdbcCacheSelection, JdbcDriverBundle,
    JdbcStatus, JdbcStorageStatus,
};
use crate::mcp::{self, McpToolInfo, ServerStatus};
use crate::policy::{PolicyCheckResult, PolicyEngine};
use crate::startup;
use crate::state::AppState;
use crate::transfer_crypto::{
    decrypt_connection_file, encrypt_connection_file, EncryptedConnectionFile,
    ENCRYPTED_CONNECTION_FORMAT, ENCRYPTED_CONNECTION_VERSION, PASSWORD_REQUIRED, UNSUPPORTED_FILE,
    WRONG_PASSWORD,
};
use crate::vault::CredentialVault;
use crate::{hide_main_window_to_tray, refresh_tray_menu};

#[derive(Debug, Clone, Serialize)]
pub struct AppUpdateInfo {
    pub version: String,
    pub current_version: String,
    pub date: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppSnapshot {
    pub version: u64,
    pub config: AppConfig,
    pub server_status: ServerStatus,
    pub emergency_disconnect: bool,
    pub audit_events: Vec<crate::audit::AuditEvent>,
    pub tools: Vec<McpToolInfo>,
    pub updater_enabled: bool,
    pub startup_error: Option<String>,
    pub auto_start_status: startup::AutoStartStatus,
    pub audit_migration: crate::audit::AuditMigrationState,
    pub access_tokens: Vec<crate::access_control::AccessTokenInfo>,
    /// Requests prepared and waiting for a human decision. The approval window
    /// opens by itself, so this only drives a manual "review" affordance for
    /// requests whose window was closed without a decision.
    pub pending_write_approvals: usize,
}

/// Boot-time health report. Deliberately separate from [`AppSnapshot`]: it must
/// stay readable even when the configuration is unusable, so the front end can
/// gate the workspace behind a recovery screen.
#[derive(Debug, Clone, Serialize)]
pub struct BootStatus {
    pub config_error: Option<ConfigLoadFailure>,
    pub onboarding_pending: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResetOutcome {
    pub backup_path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AccessTokenSecretResult {
    pub token_id: String,
    pub secret: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectionInput {
    pub connection: ConnectionConfig,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub clear_password: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct ConnectionTransferFile {
    format: String,
    version: u16,
    exported_at: String,
    connections: Vec<PortableConnection>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PortableConnection {
    name: String,
    #[serde(rename = "type")]
    kind: DbKind,
    enabled: bool,
    database: String,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    ssl_mode: Option<String>,
    #[serde(default)]
    jdbc_bundle_id: Option<String>,
    #[serde(default)]
    jdbc_url: Option<String>,
    #[serde(default)]
    jdbc_driver_class: Option<String>,
    max_rows: u32,
    query_timeout_ms: u64,
    max_connections: u32,
    #[serde(default = "default_max_result_bytes")]
    max_result_bytes: usize,
}

impl Drop for PortableConnection {
    fn drop(&mut self) {
        if let Some(password) = self.password.as_mut() {
            password.zeroize();
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ImportConnectionsResult {
    pub snapshot: AppSnapshot,
    pub imported_count: usize,
    pub skipped_count: usize,
}

const CONNECTION_TRANSFER_FORMAT: &str = "datanexa-connections";
const CONNECTION_TRANSFER_VERSION: u16 = 3;
const MAX_CONNECTION_IMPORT_BYTES: u64 = 5 * 1024 * 1024;
const MAX_CONNECTION_IMPORT_COUNT: usize = 1000;

#[tauri::command]
pub async fn get_app_snapshot(state: State<'_, Arc<AppState>>) -> Result<AppSnapshot, String> {
    snapshot(state.inner()).await.map_err(to_client_error)
}

/// Report whether the persisted configuration could be loaded. Called by the
/// front end before it mounts the workspace so a corrupt file produces a
/// recovery screen instead of a half-initialized interface.
#[tauri::command]
pub async fn get_boot_status(state: State<'_, Arc<AppState>>) -> Result<BootStatus, String> {
    Ok(BootStatus {
        config_error: state.config_error(),
        onboarding_pending: state.config.read().await.onboarding_pending,
    })
}

#[tauri::command]
pub async fn finish_onboarding(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    // This flag does not affect access or policy. Serialize with other config
    // writes without invalidating unrelated pending write approvals.
    let _transaction = state.config_transaction.write().await;
    let mut candidate = state.config.read().await.clone();
    if !candidate.onboarding_pending {
        return Ok(());
    }
    candidate.onboarding_pending = false;
    persist_config_candidate(&state.store, &state.config, candidate)
        .await
        .map_err(to_client_error)?;
    debug_log::info("config", format_args!("first-run onboarding dismissed"));
    Ok(())
}

/// Back the unreadable configuration up and replace it with defaults. Guarded
/// by the recorded boot failure so a healthy installation can never lose its
/// settings through this path.
#[tauri::command]
pub async fn reset_corrupt_config(state: State<'_, Arc<AppState>>) -> Result<ResetOutcome, String> {
    if state.config_error().is_none() {
        return Err("configuration is not in a failed state".to_string());
    }

    let _transaction = state.config_transaction.write().await;
    let backup = state.store.backup_corrupt().map_err(to_client_error)?;
    let config = state.store.reset_to_default().map_err(to_client_error)?;
    *state.config.write().await = config;

    let backup_path = backup.map(|path| path.display().to_string());
    debug_log::info(
        "startup",
        format_args!(
            "corrupt configuration reset (backup={})",
            backup_path.as_deref().unwrap_or("<none>")
        ),
    );
    // The file on disk is valid again, so a second invocation (for example
    // after a relaunch that failed) must not overwrite a healthy config.
    state.clear_config_error();
    Ok(ResetOutcome { backup_path })
}

/// Open the folder holding config.toml, selecting the file when it exists. The
/// path is resolved on the Rust side so the front end cannot open arbitrary
/// locations. Uses the config directory rather than the data directory, which
/// differ on Linux.
#[tauri::command]
pub async fn open_config_directory(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let path = state.store.path().to_path_buf();
    if path.exists() {
        return tauri_plugin_opener::reveal_item_in_dir(&path).map_err(to_client_error);
    }
    let directory = path
        .parent()
        .map(|value| value.to_path_buf())
        .ok_or_else(|| "configuration path has no parent directory".to_string())?;
    fs::create_dir_all(&directory).map_err(to_client_error)?;
    tauri_plugin_opener::open_path(&directory, None::<&str>).map_err(to_client_error)
}

/// Quit the application from the boot recovery screen.
#[tauri::command]
pub fn exit_app(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        crate::request_app_exit(&app).await;
    });
}

#[tauri::command]
pub async fn restart_app(app: AppHandle) -> Result<(), String> {
    crate::request_app_restart(&app).await
}

#[tauri::command]
pub async fn get_jdbc_status(state: State<'_, Arc<AppState>>) -> Result<JdbcStatus, String> {
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .status()
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn install_jdbc_runtime(
    state: State<'_, Arc<AppState>>,
) -> Result<crate::jdbc::JdbcRuntimeStatus, String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .install_runtime()
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn remove_jdbc_runtime(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .remove_runtime()
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn check_jdbc_runtime_update(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<String>, String> {
    let text = text_for_state(state.inner()).await;
    #[cfg(feature = "updater")]
    {
        crate::updater::check_jre_now(app)
            .await
            .map_err(|error| to_jdbc_client_error(error, &text))
    }
    #[cfg(not(feature = "updater"))]
    {
        let _ = app;
        state
            .jdbc
            .check_runtime_update()
            .await
            .map_err(|error| to_jdbc_client_error(error, &text))
    }
}

#[tauri::command]
pub async fn install_jdbc_driver(
    state: State<'_, Arc<AppState>>,
    input: InstallJdbcDriverInput,
) -> Result<JdbcDriverBundle, String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .install_driver(input)
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn import_jdbc_driver(
    state: State<'_, Arc<AppState>>,
    input: ImportJdbcDriverInput,
) -> Result<JdbcDriverBundle, String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .import_driver(input)
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn get_jdbc_storage_status(
    state: State<'_, Arc<AppState>>,
) -> Result<JdbcStorageStatus, String> {
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .storage_status()
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn clear_jdbc_cache(
    state: State<'_, Arc<AppState>>,
    selection: JdbcCacheSelection,
) -> Result<(), String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .clear_jdbc_cache(selection)
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn stop_jdbc_driver_runtime(
    state: State<'_, Arc<AppState>>,
    bundle_id: String,
) -> Result<(), String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    state
        .jdbc
        .stop_driver_sessions(&bundle_id)
        .await
        .map(|_| ())
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn delete_jdbc_driver(
    state: State<'_, Arc<AppState>>,
    bundle_id: String,
) -> Result<JdbcStatus, String> {
    let _lifecycle = state.jdbc_lifecycle.lock().await;
    let text = text_for_state(state.inner()).await;
    let _transaction = state.config_transaction.write().await;
    let connections = state.config.read().await.connections.clone();
    state
        .jdbc
        .delete_driver(&bundle_id, &connections)
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))?;
    state
        .jdbc
        .status()
        .await
        .map_err(|error| to_jdbc_client_error(error, &text))
}

#[tauri::command]
pub async fn create_access_token(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<AccessTokenSecretResult, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let (token, secret) = state.access.create(&name).await.map_err(to_client_error)?;
    Ok(AccessTokenSecretResult {
        token_id: token.id,
        secret,
    })
}

#[tauri::command]
pub async fn rename_access_token(
    state: State<'_, Arc<AppState>>,
    id: String,
    name: String,
) -> Result<AppSnapshot, String> {
    ensure_token_management_enabled(state.inner()).await?;
    state
        .access
        .rename(&id, &name)
        .await
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn set_access_token_enabled(
    state: State<'_, Arc<AppState>>,
    id: String,
    enabled: bool,
) -> Result<AppSnapshot, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let _transaction = lock_token_write_change(state.inner(), &id).await?;
    state
        .access
        .set_enabled(&id, enabled)
        .await
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn rotate_access_token(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<AccessTokenSecretResult, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let _transaction = lock_token_write_change(state.inner(), &id).await?;
    let secret = state.access.rotate(&id).await.map_err(to_client_error)?;
    Ok(AccessTokenSecretResult {
        token_id: id,
        secret,
    })
}

#[tauri::command]
pub async fn delete_access_token(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<AppSnapshot, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let _transaction = lock_token_write_change(state.inner(), &id).await?;
    state.access.delete(&id).await.map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn get_access_token_secret(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<AccessTokenSecretResult, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let secret = state.access.secret(&id).await.map_err(to_client_error)?;
    Ok(AccessTokenSecretResult {
        token_id: id,
        secret,
    })
}

#[tauri::command]
pub async fn set_token_connection_allowed(
    state: State<'_, Arc<AppState>>,
    token_id: String,
    connection_id: String,
    allowed: bool,
) -> Result<AppSnapshot, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let _transaction = lock_token_write_change(state.inner(), &token_id).await?;
    if !state
        .config
        .read()
        .await
        .connections
        .iter()
        .any(|connection| connection.id == connection_id)
    {
        return Err("Connection not found".to_string());
    }
    state
        .access
        .set_connection_allowed(&token_id, &connection_id, allowed)
        .await
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn set_token_tool_allowed(
    state: State<'_, Arc<AppState>>,
    token_id: String,
    tool_name: String,
    allowed: bool,
) -> Result<AppSnapshot, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let _transaction = lock_token_write_change(state.inner(), &token_id).await?;
    state
        .access
        .set_tool_allowed(&token_id, &tool_name, allowed)
        .await
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn set_token_write_allowed(
    state: State<'_, Arc<AppState>>,
    token_id: String,
    connection_id: String,
    operation: String,
    allowed: bool,
) -> Result<AppSnapshot, String> {
    ensure_token_management_enabled(state.inner()).await?;
    let _transaction = lock_token_write_change(state.inner(), &token_id).await?;
    let config = state.config.read().await;
    let connection = config
        .connections
        .iter()
        .find(|connection| connection.id == connection_id)
        .ok_or_else(|| "Connection not found".to_string())?;
    if allowed
        && (!connection.enabled
            || !connection.write_enabled
            || connection.write_tables.is_empty()
            || connection.kind == DbKind::Jdbc)
    {
        return Err(
            "Enable restricted writes and explicitly choose writable tables first.".to_string(),
        );
    }
    drop(config);
    state
        .access
        .set_write_allowed(&token_id, &connection_id, &operation, allowed)
        .await
        .map_err(to_client_error)?;
    drop(_transaction);
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteGrantInput {
    pub token_id: String,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
}

#[tauri::command]
pub async fn get_write_schemas(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
) -> Result<Vec<crate::write_catalog::WriteSchema>, String> {
    // The guard only covers reading the connection snapshot. Holding it across
    // the metadata I/O would block any configuration save for as long as the
    // database takes to answer.
    let connection = {
        let _guard = state.config_transaction.read().await;
        find_connection(state.inner(), &connection_id)
            .await
            .map_err(to_client_error)?
    };
    crate::write_catalog::list_schemas(&state.db, &connection, &state.vault)
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub async fn get_write_tables(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    schema: String,
    search: Option<String>,
) -> Result<Vec<crate::write_catalog::WriteTarget>, String> {
    let connection = {
        let _guard = state.config_transaction.read().await;
        find_connection(state.inner(), &connection_id)
            .await
            .map_err(to_client_error)?
    };
    crate::write_catalog::list_tables(
        &state.db,
        &connection,
        &state.vault,
        &schema,
        search.as_deref(),
    )
    .await
    .map_err(|error| error.message)
}

#[tauri::command]
pub async fn save_write_configuration(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    enabled: bool,
    tables: Vec<WriteTable>,
    grants: Vec<WriteGrantInput>,
) -> Result<AppSnapshot, String> {
    if tables.len() > 64 || grants.len() > 1000 {
        return Err("The write configuration exceeds the supported selection limit.".to_string());
    }
    let previous = find_connection(state.inner(), &connection_id)
        .await
        .map_err(to_client_error)?;
    if previous.kind == DbKind::Jdbc {
        return Err("JDBC write configuration is not supported.".to_string());
    }
    let mut resolved = Vec::new();
    for selected in tables {
        // An entry already saved with the same identity was validated when it
        // was added, and the write path re-reads its metadata before every
        // execution. Re-probing it on each autosave would turn a grant toggle
        // into a full metadata scan of the connection. This also keeps disabling
        // write access possible while the database is unreachable.
        if previous.write_tables.contains(&selected) {
            resolved.push(selected);
            continue;
        }
        let (schema, table) = crate::write_catalog::resolve_target(
            &state.db,
            &previous,
            &state.vault,
            &selected.schema,
            &selected.table,
        )
        .await
        .map_err(|error| error.message)?;
        let identity = crate::write_catalog::target_id(&previous, &schema, &table);
        if selected
            .target_id
            .as_ref()
            .is_some_and(|id| id != &identity)
        {
            return Err("The selected table identity changed; refresh the table list.".to_string());
        }
        let capability = crate::write::inspect_table(&previous, &state.vault, &schema, &table)
            .await
            .map_err(|error| error.message)?;
        if !capability.insert && !capability.update && !capability.delete {
            return Err(capability
                .reason
                .unwrap_or_else(|| "The selected table cannot be written.".to_string()));
        }
        if !resolved
            .iter()
            .any(|entry: &WriteTable| entry.target_id.as_ref() == Some(&identity))
        {
            resolved.push(WriteTable {
                schema,
                table,
                target_id: Some(identity),
            });
        }
    }
    let _guard = lock_connection_write_change(state.inner(), &connection_id).await?;
    let current = find_connection(state.inner(), &connection_id)
        .await
        .map_err(to_client_error)?;
    if serde_json::to_value(&previous).map_err(to_client_error)?
        != serde_json::to_value(&current).map_err(to_client_error)?
    {
        return Err(
            "The connection changed while tables were being selected. Reload before saving."
                .to_string(),
        );
    }
    let tokens = state.access.list().await.map_err(to_client_error)?;
    let mut seen = HashSet::new();
    let mut desired = Vec::new();
    for grant in grants {
        if !seen.insert(grant.token_id.clone()) {
            return Err("Duplicate access token in write configuration.".to_string());
        }
        let token = tokens
            .iter()
            .find(|token| token.id == grant.token_id)
            .ok_or_else(|| "An access token changed; reload before saving.".to_string())?;
        if (grant.insert || grant.update || grant.delete)
            && (!token.enabled
                || token.denied_connections.contains(&connection_id)
                || token
                    .denied_tools
                    .iter()
                    .any(|tool| tool == crate::config::WRITE_SUBMIT_TOOL))
        {
            let already_granted = [
                ("insert", grant.insert),
                ("update", grant.update),
                ("delete", grant.delete),
            ]
            .iter()
            .all(|(operation, allowed)| {
                !allowed
                    || token.write_grants.iter().any(|old| {
                        old.connection_id == connection_id && old.operation == *operation
                    })
            });
            if !already_granted {
                return Err("Allow this token to access the connection and submit tool before granting new write operations.".to_string());
            }
        }
        desired.push((grant.token_id, grant.insert, grant.update, grant.delete));
    }
    let mut candidate = state.config.read().await.clone();
    let connection = candidate
        .connections
        .iter_mut()
        .find(|connection| connection.id == connection_id)
        .ok_or_else(|| "Connection not found".to_string())?;
    connection.write_enabled = enabled;
    let table_count = resolved.len();
    connection.write_tables = resolved;
    candidate
        .normalize_and_validate()
        .map_err(to_client_error)?;
    // Cross-store updates cannot be atomic. Revoke first and keep writes
    // disabled on any persistence failure, rather than retaining broader grants.
    state
        .access
        .clear_connection_write_grants(&connection_id)
        .await
        .map_err(to_client_error)?;
    persist_config_candidate(&state.store, &state.config, candidate)
        .await
        .map_err(to_client_error)?;
    if let Err(error) = state
        .access
        .replace_connection_write_grants(&connection_id, &desired)
        .await
    {
        if let Some(connection) = state
            .config
            .write()
            .await
            .connections
            .iter_mut()
            .find(|connection| connection.id == connection_id)
        {
            connection.write_enabled = false;
        }
        crate::debug_log::warn(
            "write_config",
            format_args!(
                "write grants could not be saved; write access stays disabled (connection_id={connection_id})"
            ),
        );
        return Err(format!(
            "Write permissions were not saved; writes remain unavailable. {}",
            to_client_error(error)
        ));
    }
    drop(_guard);
    state.plugin_access.emit_catalog_changed();
    crate::debug_log::info(
        "write_config",
        format_args!(
            "write configuration saved (connection_id={connection_id}, enabled={enabled}, tables={table_count}, grants={})",
            desired.len()
        ),
    );
    snapshot(state.inner()).await.map_err(to_client_error)
}

async fn lock_token_write_change<'a>(
    state: &'a Arc<AppState>,
    token_id: &str,
) -> Result<tokio::sync::RwLockWriteGuard<'a, ()>, String> {
    state
        .writes
        .invalidate_token(token_id)
        .await
        .map_err(|error| error.message)?;
    let transaction = state.config_transaction.write().await;
    state
        .writes
        .invalidate_token(token_id)
        .await
        .map_err(|error| error.message)?;
    Ok(transaction)
}

async fn lock_connection_write_change<'a>(
    state: &'a Arc<AppState>,
    connection_id: &str,
) -> Result<tokio::sync::RwLockWriteGuard<'a, ()>, String> {
    state
        .writes
        .invalidate_connection(connection_id)
        .await
        .map_err(|error| error.message)?;
    let transaction = state.config_transaction.write().await;
    state
        .writes
        .invalidate_connection(connection_id)
        .await
        .map_err(|error| error.message)?;
    Ok(transaction)
}

async fn ensure_token_management_enabled(state: &Arc<AppState>) -> Result<(), String> {
    if state.config.read().await.server.require_token {
        Ok(())
    } else {
        Err("Bearer authentication must be enabled before managing access tokens.".to_string())
    }
}

#[tauri::command]
pub async fn save_server_config(
    state: State<'_, Arc<AppState>>,
    server: ServerConfig,
) -> Result<AppSnapshot, String> {
    let text = text_for_state(state.inner()).await;
    if !is_local_host(&server.host) {
        return Err(text.local_host_only().to_string());
    }

    // `server` is moved into reconfigure, and the entry should only appear
    // once the new configuration actually took effect.
    let host = server.host.clone();
    let port = server.port;
    let plugin_port = server.plugin_port();
    mcp::reconfigure(state.inner().clone(), server)
        .await
        .map_err(to_client_error)?;
    crate::debug_log::info(
        "settings",
        format_args!("server configuration saved (host={host}, mcp_port={port}, plugin_port={plugin_port})"),
    );

    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn save_settings_config(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    settings: SettingsConfig,
    apply_auto_start: bool,
) -> Result<AppSnapshot, String> {
    let previous_auto_start = state.config.read().await.settings.auto_start_mcp;
    let previous_settings = state.config.read().await.settings.clone();
    let text = commit_config(state.inner(), |config| {
        let mut settings = normalize_settings(settings);
        if !apply_auto_start {
            settings.auto_start_mcp = previous_auto_start;
        }
        let text = backend_text(&settings.language);
        config.settings = settings;
        Ok(text)
    })
    .await
    .map_err(to_client_error)?;
    #[cfg(feature = "updater")]
    {
        let acceleration_enabled = state.config.read().await.settings.github_acceleration;
        let acceleration_changed = previous_settings.github_acceleration != acceleration_enabled;
        if acceleration_changed {
            debug_log::info(
                "settings",
                format_args!(
                    "GitHub acceleration setting changed (enabled={acceleration_enabled})"
                ),
            );
            // Switching routes should take effect on the next check instead of
            // waiting out the 24-hour window.
            if let Err(error) = crate::updater::reset_check_schedule(&app) {
                debug_log::warn(
                    "settings",
                    format_args!("failed to reset the update check schedule: {error}"),
                );
            }
        }
    }
    if debug_log::is_enabled() {
        // Record which setting keys changed, never the values, so the log
        // stays useful as a timeline without capturing sensitive state.
        let changed = changed_setting_keys(&previous_settings, &state.config.read().await.settings);
        if changed.is_empty() {
            debug_log::info("settings", format_args!("settings saved (no changes)"));
        } else {
            debug_log::info(
                "settings",
                format_args!("settings updated (changed: {})", changed.join(", ")),
            );
        }
    }
    // Apply the debug logging switch immediately so no restart is required.
    debug_log::set_enabled(state.config.read().await.settings.debug_logging_enabled);
    if apply_auto_start {
        let auto_start = state.config.read().await.settings.auto_start_mcp;
        let startup_started = Instant::now();
        let startup_result = if auto_start {
            startup::enable()
        } else {
            startup::disable()
        };
        if let Err(error) = startup_result {
            let reason = sanitize_text(&error.to_string());
            record_startup_event(
                state.inner(),
                "system.auto_start_mcp",
                reason.clone(),
                startup_started.elapsed(),
            )
            .await;
            let _ = commit_config(state.inner(), |config| {
                config.settings.auto_start_mcp = previous_auto_start;
                Ok(())
            })
            .await;
            return Err(reason);
        }
    }
    let (audit_retention_days, security_alert_popup_enabled) = {
        let config = state.config.read().await;
        (
            config.settings.audit_retention_days,
            config.settings.security_alert_popup_enabled,
        )
    };
    if !security_alert_popup_enabled {
        crate::security_alert::dismiss_if_open(&app).await;
    }
    state
        .audit
        .trim(audit_retention_days)
        .await
        .map_err(to_client_error)?;

    // The macOS menu bar is native UI: its labels are baked in when the menu is
    // built, so switching the in-app language has to rebuild it as well.
    #[cfg(target_os = "macos")]
    {
        let language_changed = {
            let config = state.config.read().await;
            config.settings.language != previous_settings.language
        };
        if language_changed {
            if let Err(error) = crate::app_menu::install(&app, text) {
                debug_log::error(
                    "menu",
                    format_args!("failed to reinstall the application menu: {error}"),
                );
            }
        }
    }

    let mcp_running = mcp::status(state.inner()).await.running;
    refresh_tray_menu(
        &app,
        text,
        mcp_running,
        state.mcp.read().await.startup_error.is_some(),
        state.audit.is_ready().await,
    )
    .map_err(to_client_error)?;

    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn export_connections(
    state: State<'_, Arc<AppState>>,
    path: String,
    password: Option<String>,
) -> Result<usize, String> {
    // Whether the file leaves the OS credential vault with its passwords still protected is
    // the fact worth keeping, not just how many connections went out.
    let protection = if password.is_some() {
        "encrypted"
    } else {
        "plaintext"
    };
    match write_connection_export(&state, &path, password).await {
        Ok(count) => {
            debug_log::info(
                "transfer",
                format_args!("connections exported (count={count}, protection={protection})"),
            );
            Ok(count)
        }
        Err(error) => {
            debug_log::error(
                "transfer",
                format_args!("connection export failed: {error}"),
            );
            Err(error)
        }
    }
}

async fn write_connection_export(
    state: &Arc<AppState>,
    path: &str,
    password: Option<String>,
) -> Result<usize, String> {
    let path = transfer_path(path)?;
    let password = password.map(Zeroizing::new);
    let password = password.as_ref().map(|password| password.as_str());
    let _transaction = state.config_transaction.read().await;
    let connections = state.config.read().await.connections.clone();
    let mut portable_connections = Vec::with_capacity(connections.len());

    for connection in connections {
        // Named apart from the encryption password above: this one belongs to the connection
        // and is read out of the vault to travel with the export.
        let connection_password = match connection.credential_ref.as_deref() {
            Some(credential_ref) => Some(
                state
                    .vault
                    .get(credential_ref)
                    .map_err(to_client_error)?
                    .ok_or_else(|| {
                        "A connection references a saved password that is missing from the credential vault."
                            .to_string()
                    })?
                    .as_str()
                    .to_owned(),
            ),
            None => None,
        };

        portable_connections.push(PortableConnection {
            name: connection.name,
            kind: connection.kind,
            enabled: connection.enabled,
            database: connection.database,
            host: connection.host,
            port: connection.port,
            username: connection.username,
            password: connection_password,
            ssl_mode: connection.ssl_mode,
            jdbc_bundle_id: connection.jdbc_bundle_id,
            jdbc_url: connection.jdbc_url,
            jdbc_driver_class: connection.jdbc_driver_class,
            max_rows: connection.max_rows,
            query_timeout_ms: connection.query_timeout_ms,
            max_connections: connection.max_connections,
            max_result_bytes: connection.max_result_bytes,
        });
    }

    let exported_count = portable_connections.len();
    let transfer = ConnectionTransferFile {
        format: CONNECTION_TRANSFER_FORMAT.to_string(),
        version: CONNECTION_TRANSFER_VERSION,
        exported_at: Utc::now().to_rfc3339(),
        connections: portable_connections,
    };
    let plaintext = Zeroizing::new(serde_json::to_vec_pretty(&transfer).map_err(to_client_error)?);
    let mut contents = Zeroizing::new(match password {
        Some(password) => {
            let encrypted = encrypt_connection_file(plaintext.as_slice(), password)?;
            serde_json::to_vec_pretty(&encrypted).map_err(to_client_error)?
        }
        None => plaintext.to_vec(),
    });
    contents.push(b'\n');
    fs::write(path, contents.as_slice()).map_err(to_client_error)?;

    Ok(exported_count)
}

#[derive(Debug, Serialize)]
pub struct ConnectionFileInspection {
    pub encrypted: bool,
    pub exported_at: Option<String>,
}

/// Reads only the header fields, so the connection list is never deserialized during
/// inspection. An encrypted file's ciphertext stays base64 and a plaintext file's secrets
/// are only touched by the import path that actually needs them.
#[derive(Debug, Deserialize)]
struct ConnectionFileHeader {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    version: Option<u16>,
    #[serde(default)]
    exported_at: Option<String>,
}

#[tauri::command]
pub async fn inspect_connection_file(path: String) -> Result<ConnectionFileInspection, String> {
    match read_connection_file_inspection(&path) {
        Ok(inspection) => Ok(inspection),
        Err(error) => {
            // Nothing else records this: the caller never reaches the import command when the
            // file is rejected here, so this is the only trace of the attempt.
            debug_log::warn(
                "transfer",
                format_args!("connection file rejected ({error})"),
            );
            Err(error)
        }
    }
}

fn read_connection_file_inspection(path: &str) -> Result<ConnectionFileInspection, String> {
    let path = transfer_path(path)?;
    let metadata = fs::metadata(path).map_err(to_client_error)?;
    if metadata.len() > MAX_CONNECTION_IMPORT_BYTES {
        return Err("The connection import file is larger than 5 MB.".to_string());
    }

    let contents = Zeroizing::new(fs::read(path).map_err(to_client_error)?);
    let header: ConnectionFileHeader =
        serde_json::from_slice(contents.as_slice()).map_err(|_| UNSUPPORTED_FILE.to_string())?;

    match header.format.as_deref() {
        Some(CONNECTION_TRANSFER_FORMAT) => Ok(ConnectionFileInspection {
            encrypted: false,
            exported_at: header.exported_at,
        }),
        Some(ENCRYPTED_CONNECTION_FORMAT) => {
            if header.version != Some(ENCRYPTED_CONNECTION_VERSION) {
                return Err(UNSUPPORTED_FILE.to_string());
            }
            Ok(ConnectionFileInspection {
                encrypted: true,
                exported_at: header.exported_at,
            })
        }
        _ => Err(UNSUPPORTED_FILE.to_string()),
    }
}

fn parse_connection_transfer_file(contents: &[u8]) -> Result<ConnectionTransferFile, String> {
    let transfer: ConnectionTransferFile =
        serde_json::from_slice(contents).map_err(|_| UNSUPPORTED_FILE.to_string())?;
    // The version gate is what makes an encrypted file fail loudly on an older build instead
    // of being read as a connection list. Keep it ahead of any field that could default.
    if transfer.format != CONNECTION_TRANSFER_FORMAT || !matches!(transfer.version, 1..=3) {
        return Err(UNSUPPORTED_FILE.to_string());
    }
    if transfer.connections.len() > MAX_CONNECTION_IMPORT_COUNT {
        return Err("A connection import file can contain at most 1000 connections.".to_string());
    }
    Ok(transfer)
}

fn read_connection_transfer_file(
    path: &Path,
    password: Option<&str>,
) -> Result<ConnectionTransferFile, String> {
    let metadata = fs::metadata(path).map_err(to_client_error)?;
    if metadata.len() > MAX_CONNECTION_IMPORT_BYTES {
        return Err("The connection import file is larger than 5 MB.".to_string());
    }

    let contents = Zeroizing::new(fs::read(path).map_err(to_client_error)?);
    let header: ConnectionFileHeader =
        serde_json::from_slice(contents.as_slice()).map_err(|_| UNSUPPORTED_FILE.to_string())?;
    if header.format.as_deref() != Some(ENCRYPTED_CONNECTION_FORMAT) {
        return parse_connection_transfer_file(contents.as_slice());
    }
    if header.version != Some(ENCRYPTED_CONNECTION_VERSION) {
        return Err(UNSUPPORTED_FILE.to_string());
    }

    let password = password
        .filter(|password| !password.is_empty())
        .ok_or_else(|| PASSWORD_REQUIRED.to_string())?;
    let encrypted: EncryptedConnectionFile =
        serde_json::from_slice(contents.as_slice()).map_err(|_| UNSUPPORTED_FILE.to_string())?;
    let plaintext = decrypt_connection_file(&encrypted, password)?;
    parse_connection_transfer_file(plaintext.as_slice())
}

#[tauri::command]
pub async fn import_connections(
    state: State<'_, Arc<AppState>>,
    path: String,
    password: Option<String>,
) -> Result<ImportConnectionsResult, String> {
    let protection = password
        .as_deref()
        .is_some_and(|password| !password.is_empty());
    match apply_connection_import(&state, &path, password).await {
        Ok(result) => {
            debug_log::info(
                "transfer",
                format_args!(
                    "connections imported (imported={}, skipped={}, protection={})",
                    result.imported_count,
                    result.skipped_count,
                    if protection { "encrypted" } else { "plaintext" },
                ),
            );
            Ok(result)
        }
        Err(error) => {
            // A wrong password, a missing password and a foreign file all mean the user handed
            // over something unusable, which is ordinary rather than a fault of the app.
            let rejected =
                error == WRONG_PASSWORD || error == PASSWORD_REQUIRED || error == UNSUPPORTED_FILE;
            if rejected {
                debug_log::warn(
                    "transfer",
                    format_args!("connection import rejected ({error})"),
                );
            } else {
                debug_log::error(
                    "transfer",
                    format_args!("connection import failed: {error}"),
                );
            }
            Err(error)
        }
    }
}

async fn apply_connection_import(
    state: &Arc<AppState>,
    path: &str,
    password: Option<String>,
) -> Result<ImportConnectionsResult, String> {
    let path = transfer_path(path)?;
    let password = password.map(Zeroizing::new);
    let password = password.as_ref().map(|password| password.as_str());
    let mut transfer = read_connection_transfer_file(path, password)?;

    let total_count = transfer.connections.len();
    let mut imported_count = 0;
    let _transaction = state.config_transaction.write().await;
    let mut candidate = state.config.read().await.clone();
    let text = backend_text(&candidate.settings.language);
    let mut existing_ids = candidate
        .connections
        .iter()
        .map(|connection| connection.id.clone())
        .collect::<HashSet<_>>();
    let mut credentials = Vec::new();

    for mut portable in transfer.connections.drain(..) {
        let id = next_import_connection_id(&mut existing_ids);
        // Named apart from the encryption password above: this one came out of the file.
        let connection_password = portable
            .password
            .take()
            .filter(|password| !password.is_empty())
            .map(Zeroizing::new);
        let credential_ref = connection_password
            .as_ref()
            .map(|_| CredentialVault::credential_ref(&id));
        let connection = ConnectionConfig {
            id,
            name: std::mem::take(&mut portable.name),
            kind: portable.kind.clone(),
            enabled: portable.enabled,
            database: std::mem::take(&mut portable.database),
            host: portable.host.take(),
            port: portable.port,
            username: portable.username.take(),
            credential_ref: credential_ref.clone(),
            ssl_mode: portable.ssl_mode.take(),
            jdbc_bundle_id: portable.jdbc_bundle_id.take(),
            jdbc_url: portable.jdbc_url.take(),
            jdbc_driver_class: portable.jdbc_driver_class.take(),
            max_rows: portable.max_rows,
            query_timeout_ms: portable.query_timeout_ms,
            max_connections: portable.max_connections,
            max_result_bytes: portable.max_result_bytes,
            write_enabled: false,
            write_tables: Vec::new(),
        };
        if !append_importable_connection(&mut candidate, connection, &text, |bundle_id| {
            state.jdbc.ensure_bundle_exists(bundle_id)
        }) {
            continue;
        }
        imported_count += 1;
        if let (Some(credential_ref), Some(connection_password)) =
            (credential_ref, connection_password)
        {
            credentials.push((credential_ref, connection_password));
        }
    }

    if imported_count == 0 {
        drop(_transaction);
        return Ok(ImportConnectionsResult {
            snapshot: snapshot(state).await.map_err(to_client_error)?,
            imported_count,
            skipped_count: total_count,
        });
    }

    let mut saved_credential_refs = Vec::with_capacity(credentials.len());
    for (credential_ref, password) in credentials {
        if let Err(error) = state.vault.put_secret(&credential_ref, password) {
            return Err(import_failure_with_rollback(
                "Credential import failed",
                error,
                &state.vault,
                &saved_credential_refs,
            ));
        }
        saved_credential_refs.push(credential_ref);
    }

    if let Err(error) = persist_config_candidate(&state.store, &state.config, candidate).await {
        return Err(import_failure_with_rollback(
            "Configuration import failed",
            error,
            &state.vault,
            &saved_credential_refs,
        ));
    }
    drop(_transaction);
    state.plugin_access.emit_catalog_changed();

    Ok(ImportConnectionsResult {
        snapshot: snapshot(state).await.map_err(to_client_error)?,
        imported_count,
        skipped_count: total_count - imported_count,
    })
}

#[tauri::command]
pub async fn set_mcp_tool_enabled(
    state: State<'_, Arc<AppState>>,
    name: String,
    enabled: bool,
) -> Result<AppSnapshot, String> {
    let text = text_for_state(state.inner()).await;
    if !is_known_tool(&name) {
        return Err(text.unknown_mcp_tool(&name));
    }

    commit_config(state.inner(), |config| {
        config.normalize();
        // The three restricted-write tools are one capability; a toggle on any
        // of them changes the whole group.
        set_tool_enabled(&mut config.tools, &name, enabled);
        Ok(())
    })
    .await
    .map_err(to_client_error)?;

    crate::debug_log::info(
        "settings",
        format_args!(
            "MCP tool enabled state changed (tool={name}, enabled={enabled}, write_group={})",
            is_write_tool(&name)
        ),
    );

    snapshot(state.inner()).await.map_err(to_client_error)
}

/// Whether saving this connection changes its write target or credential. The
/// write path binds grants to one database and credential, so a saved
/// connection with a different target cannot keep its previous grants.
fn write_target_changed(
    previous: &ConnectionConfig,
    next: &ConnectionConfig,
    credential_changed: bool,
    clear_password: bool,
) -> bool {
    previous.kind != next.kind
        || previous.database != next.database
        || previous.host != next.host
        || previous.port != next.port
        || previous.username != next.username
        || previous.ssl_mode != next.ssl_mode
        || credential_changed
        || (clear_password && previous.credential_ref.is_some())
}

/// Returns whether saving this connection would revoke configured write grants,
/// so the desktop app can warn before a destructive save. Re-entering the stored
/// password is not a credential change; connections with no writable tables or
/// token/plugin write grants have nothing to revoke.
#[tauri::command]
pub async fn preview_connection_write_impact(
    state: State<'_, Arc<AppState>>,
    input: ConnectionInput,
) -> Result<bool, String> {
    let ConnectionInput {
        connection,
        password,
        clear_password,
    } = input;
    let connection = normalize_connection(connection);
    let password = password
        .filter(|value| !value.is_empty())
        .map(Zeroizing::new);
    let previous = {
        let config = state.config.read().await;
        config
            .connections
            .iter()
            .find(|existing| existing.id == connection.id)
            .cloned()
    };
    let Some(previous) = previous else {
        return Ok(false);
    };
    let trusted_ref = previous
        .credential_ref
        .clone()
        .unwrap_or_else(|| CredentialVault::credential_ref(&previous.id));
    let stored_credential = if password.is_some() {
        state.vault.get(&trusted_ref).map_err(to_client_error)?
    } else {
        None
    };
    let credential_changed = match (&password, &stored_credential) {
        (Some(requested), Some(stored)) => requested.as_str() != stored.as_str(),
        (Some(_), None) => true,
        _ => false,
    };
    if !write_target_changed(&previous, &connection, credential_changed, clear_password) {
        return Ok(false);
    }
    if !previous.write_tables.is_empty() {
        return Ok(true);
    }
    let has_token_grants = state
        .access
        .list()
        .await
        .map_err(to_client_error)?
        .iter()
        .any(|token| {
            token
                .write_grants
                .iter()
                .any(|grant| grant.connection_id == previous.id)
        });
    if has_token_grants {
        return Ok(true);
    }
    if !state.plugin_access.is_available() {
        return Ok(false);
    }
    Ok(state
        .plugin_access
        .list()
        .map_err(|error| error.to_string())?
        .iter()
        .any(|grant| grant.write_grants.contains_key(&previous.id)))
}

#[tauri::command]
pub async fn upsert_connection(
    state: State<'_, Arc<AppState>>,
    input: ConnectionInput,
) -> Result<AppSnapshot, String> {
    validate_password_input(input.clear_password, input.password.as_deref())?;
    let text = text_for_state(state.inner()).await;
    validate_connection(&input.connection, &text).map_err(to_client_error)?;
    let clear_password = input.clear_password;
    let mut connection = normalize_connection(input.connection);
    let password = input.password.filter(|value| !value.is_empty());
    let updates_credential = password.is_some();
    {
        let _transaction = lock_connection_write_change(state.inner(), &connection.id).await?;
        if connection.kind == DbKind::Jdbc {
            state
                .jdbc
                .ensure_bundle_exists(
                    connection
                        .jdbc_bundle_id
                        .as_deref()
                        .ok_or_else(|| text.jdbc_driver_required().to_string())?,
                )
                .map_err(|error| to_jdbc_client_error(error, &text))?;
        }

        let mut candidate = state.config.read().await.clone();
        let existing = candidate
            .connections
            .iter()
            .find(|existing| existing.id == connection.id)
            .cloned();
        let existing_ref = existing
            .as_ref()
            .and_then(|existing| existing.credential_ref.clone());
        let trusted_ref = existing_ref
            .clone()
            .unwrap_or_else(|| CredentialVault::credential_ref(&connection.id));
        let previous_credential = if password.is_some() {
            state.vault.get(&trusted_ref).map_err(to_client_error)?
        } else {
            None
        };
        let credential_changed = match (&password, &previous_credential) {
            (Some(requested), Some(stored)) => requested.as_str() != stored.as_str(),
            (Some(_), None) => true,
            _ => false,
        };
        let target_changed = existing.as_ref().is_some_and(|previous| {
            write_target_changed(previous, &connection, credential_changed, clear_password)
        });
        if target_changed {
            // A grant is for a particular database and credential, not a reusable name.
            connection.write_enabled = false;
            connection.write_tables.clear();
            state
                .access
                .clear_connection_write_grants(&connection.id)
                .await
                .map_err(to_client_error)?;
            if state.plugin_access.is_available() {
                state
                    .plugin_access
                    .clear_connection_write_grants(&connection.id)
                    .map_err(|error| error.to_string())?;
            }
            debug_log::info(
                "connection",
                format_args!(
                    "write grants revoked after connection target change (id={})",
                    connection.id
                ),
            );
        }

        connection.credential_ref = if clear_password {
            None
        } else if password.is_some() {
            Some(trusted_ref.clone())
        } else {
            existing_ref.clone()
        };

        if let Some(existing) = candidate
            .connections
            .iter_mut()
            .find(|existing| existing.id == connection.id)
        {
            *existing = connection.clone();
        } else {
            candidate.connections.push(connection.clone());
        }
        candidate
            .normalize_and_validate()
            .map_err(to_client_error)?;
        let credential_to_delete = candidate
            .connections
            .iter()
            .find(|candidate| candidate.id == connection.id)
            .and_then(|candidate| removed_credential_ref(existing_ref.clone(), candidate));

        if let Some(password) = password {
            if let Err(error) = state.vault.put(&trusted_ref, password) {
                let rollback = if let Some(previous) = previous_credential {
                    state.vault.put_secret(&trusted_ref, previous)
                } else {
                    state.vault.delete(&trusted_ref)
                };
                return Err(match rollback {
                    Ok(()) => to_client_error(error),
                    Err(rollback_error) => format!(
                        "Credential update failed: {}; credential rollback also failed: {}",
                        to_client_error(error),
                        to_client_error(rollback_error)
                    ),
                });
            }
        }

        if let Err(error) = persist_invalidating_candidate(
            &state.store,
            &state.config,
            &state.db,
            &state.jdbc,
            candidate,
            std::slice::from_ref(&connection.id),
        )
        .await
        {
            let rollback = if updates_credential {
                if let Some(previous) = previous_credential {
                    state.vault.put_secret(&trusted_ref, previous)
                } else {
                    state.vault.delete(&trusted_ref)
                }
            } else {
                Ok(())
            };
            if let Err(rollback_error) = rollback {
                return Err(format!(
                    "Configuration save failed: {}; credential rollback also failed: {}",
                    to_client_error(error),
                    to_client_error(rollback_error)
                ));
            }
            return Err(to_client_error(error));
        }
        if let Some(credential_ref) = credential_to_delete {
            state.vault.delete(&credential_ref).map_err(|error| {
                format!(
                    "Connection was saved without credentials, but the orphan credential could not be deleted: {}",
                    to_client_error(error)
                )
            })?;
        }
    }
    state.plugin_access.emit_catalog_changed();
    debug_log::info(
        "connection",
        format_args!(
            "connection saved (id={}, name={}, kind={})",
            connection.id,
            connection.name,
            match connection.kind {
                DbKind::Sqlite => "sqlite",
                DbKind::Mysql => "mysql",
                DbKind::Postgres => "postgres",
                DbKind::Jdbc => "jdbc",
            }
        ),
    );
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn delete_connection(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<AppSnapshot, String> {
    let _transaction = lock_connection_write_change(state.inner(), &id).await?;
    state
        .access
        .clear_connection_write_grants(&id)
        .await
        .map_err(to_client_error)?;
    if state.plugin_access.is_available() {
        state
            .plugin_access
            .clear_connection_write_grants(&id)
            .map_err(|error| error.to_string())?;
    }
    let mut candidate = state.config.read().await.clone();
    let connection_name = candidate
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .map(|connection| connection.name.clone());
    let credential_ref = candidate
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .and_then(|connection| connection.credential_ref.clone());
    candidate
        .connections
        .retain(|connection| connection.id != id);
    candidate
        .normalize_and_validate()
        .map_err(to_client_error)?;
    persist_invalidating_candidate(
        &state.store,
        &state.config,
        &state.db,
        &state.jdbc,
        candidate,
        std::slice::from_ref(&id),
    )
    .await
    .map_err(to_client_error)?;
    if let Some(credential_ref) = credential_ref {
        state.vault.delete(&credential_ref).map_err(|error| {
            format!(
                "Connection was deleted, but its orphan credential could not be deleted: {}",
                to_client_error(error)
            )
        })?;
    }
    drop(_transaction);
    state.plugin_access.emit_catalog_changed();
    debug_log::info(
        "connection",
        format_args!(
            "connection deleted (id={}, name={})",
            id,
            connection_name.as_deref().unwrap_or("unknown")
        ),
    );

    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn set_connection_enabled(
    state: State<'_, Arc<AppState>>,
    id: String,
    enabled: bool,
) -> Result<AppSnapshot, String> {
    let invalidation_ids = (!enabled)
        .then(|| id.clone())
        .into_iter()
        .collect::<Vec<_>>();
    commit_config_invalidating(state.inner(), &invalidation_ids, |config| {
        let Some(connection) = config
            .connections
            .iter_mut()
            .find(|connection| connection.id == id)
        else {
            return Err(anyhow::anyhow!("connection not found"));
        };

        connection.enabled = enabled;
        Ok(())
    })
    .await
    .map_err(to_client_error)?;

    crate::debug_log::info(
        "connection",
        format_args!("connection enabled state changed (id={id}, enabled={enabled})"),
    );

    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn disable_all_connections(
    state: State<'_, Arc<AppState>>,
) -> Result<AppSnapshot, String> {
    let _lifecycle = state.mcp_lifecycle.lock().await;
    if state.is_emergency_disabled() {
        state.exit_emergency_mode().await;
        crate::debug_log::warn("connection", format_args!("emergency disconnect released"));
        return snapshot(state.inner()).await.map_err(to_client_error);
    }
    if !state.mcp.read().await.running {
        // The request is rejected before anything changes, so the debug log
        // records why the button had no effect.
        crate::debug_log::warn(
            "connection",
            format_args!("emergency disconnect rejected: the MCP server is not running"),
        );
        return Err(
            "MCP server must be running before emergency disconnect can be enabled".to_string(),
        );
    }

    state.enter_emergency_mode().await;
    state.close_database_sessions().await;
    crate::debug_log::warn(
        "connection",
        format_args!(
            "emergency disconnect engaged, in-flight requests cancelled and all native/JDBC sessions closed"
        ),
    );

    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn clear_audit_events(state: State<'_, Arc<AppState>>) -> Result<AppSnapshot, String> {
    state.audit.clear().await.map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn retry_audit_migration(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<AppSnapshot, String> {
    if !matches!(
        state.audit.migration_state().await,
        crate::audit::AuditMigrationState::Failed { .. }
    ) {
        return Err("Audit log migration can only be retried after a failure.".to_string());
    }
    let retention_days = state.config.read().await.settings.audit_retention_days;
    state
        .audit
        .retry(retention_days)
        .await
        .map_err(to_client_error)?;
    let language = state.config.read().await.settings.language.clone();
    refresh_tray_menu(&app, backend_text(&language), false, false, true)
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn clear_legacy_audit_log(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<AppSnapshot, String> {
    if !matches!(
        state.audit.migration_state().await,
        crate::audit::AuditMigrationState::Failed { .. }
    ) {
        return Err("Legacy audit logs can only be cleared after migration fails.".to_string());
    }
    state.audit.clear_legacy().await.map_err(to_client_error)?;
    let language = state.config.read().await.settings.language.clone();
    refresh_tray_menu(&app, backend_text(&language), false, false, true)
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn test_connection(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<String, String> {
    let _config_transaction = state.config_transaction.read().await;
    let text = text_for_state(state.inner()).await;
    let connection = find_connection(state.inner(), &id)
        .await
        .map_err(to_client_error)?;
    if connection.kind == DbKind::Jdbc {
        return match state
            .jdbc
            .test_connection(&connection, &state.vault, None)
            .await
        {
            Ok(report) => {
                debug_log::info(
                    "connection_test",
                    format_args!(
                        "JDBC connection test passed (id={}, elapsed_ms={}, database={} {}, driver={} {})",
                        connection.id,
                        report.elapsed.as_millis(),
                        report.database_product,
                        report.database_version,
                        report.driver_name,
                        report.driver_version,
                    ),
                );
                Ok(text.connection_test_ok(report.elapsed.as_millis()))
            }
            Err(error) => {
                debug_log::error(
                    "connection_test",
                    format_args!(
                        "JDBC connection test failed (id={}, error={})",
                        connection.id,
                        database_error_summary(&error, true)
                    ),
                );
                Err(to_jdbc_client_error(error, &text))
            }
        };
    }
    state.db.close(&id).await;
    match state
        .db
        .test_connection(&connection, &state.vault, &text)
        .await
    {
        Ok(duration) => Ok(text.connection_test_ok(duration.as_millis())),
        Err(error) => {
            debug_log::error(
                "connection_test",
                format_args!(
                    "connection test failed (id={}, error={})",
                    connection.id,
                    database_error_summary(&error, true)
                ),
            );
            let diagnostics = state.db.diagnostics(&connection, &state.vault, &text);
            Err(format!(
                "{}\n{}",
                to_client_error(error),
                format_diagnostics_for_client(&diagnostics, &text)
            ))
        }
    }
}

#[tauri::command]
pub async fn test_connection_input(
    state: State<'_, Arc<AppState>>,
    input: ConnectionInput,
) -> Result<String, String> {
    let _config_transaction = state.config_transaction.read().await;
    let text = text_for_state(state.inner()).await;
    validate_connection(&input.connection, &text).map_err(to_client_error)?;

    let clear_password = input.clear_password;
    let password = input.password;
    let mut connection = normalize_connection(input.connection);
    if clear_password {
        connection.credential_ref = None;
    }

    let password_override = if clear_password {
        None
    } else {
        password.as_deref().filter(|value| !value.is_empty())
    };

    if connection.kind == DbKind::Jdbc {
        return match state
            .jdbc
            .test_connection(&connection, &state.vault, password_override)
            .await
        {
            Ok(report) => {
                debug_log::info(
                    "connection_test",
                    format_args!(
                        "JDBC connection test passed (elapsed_ms={}, database={} {}, driver={} {})",
                        report.elapsed.as_millis(),
                        report.database_product,
                        report.database_version,
                        report.driver_name,
                        report.driver_version,
                    ),
                );
                Ok(text.connection_test_ok(report.elapsed.as_millis()))
            }
            Err(error) => {
                debug_log::error(
                    "connection_test",
                    format_args!(
                        "JDBC connection test failed (error={})",
                        database_error_summary(&error, true)
                    ),
                );
                Err(to_jdbc_client_error(error, &text))
            }
        };
    }

    match state
        .db
        .test_connection_once(&connection, &state.vault, password_override, &text)
        .await
    {
        Ok(duration) => Ok(text.connection_test_ok(duration.as_millis())),
        Err(error) => {
            debug_log::error(
                "connection_test",
                format_args!(
                    "connection test failed (error={})",
                    database_error_summary(&error, true)
                ),
            );
            Err(to_client_error(&error))
        }
    }
}

#[tauri::command]
pub async fn diagnose_connection(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<ConnectionDiagnostics, String> {
    let _config_transaction = state.config_transaction.read().await;
    let text = text_for_state(state.inner()).await;
    let connection = find_connection(state.inner(), &id)
        .await
        .map_err(to_client_error)?;
    Ok(state.db.diagnostics(&connection, &state.vault, &text))
}

#[tauri::command]
pub async fn start_mcp_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<AppSnapshot, String> {
    let started = std::time::Instant::now();
    if let Err(error) = mcp::start(state.inner().clone()).await {
        let reason = error.to_string();
        state.mcp.write().await.startup_error = Some(reason.clone());
        record_startup_event(
            state.inner(),
            "system.start_mcp",
            reason.clone(),
            started.elapsed(),
        )
        .await;
        let text = text_for_state(state.inner()).await;
        let _ = refresh_tray_menu(&app, text, false, true, state.audit.is_ready().await);
        return Err(reason);
    }
    let text = text_for_state(state.inner()).await;
    refresh_tray_menu(&app, text, true, false, true).map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn stop_mcp_server(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<AppSnapshot, String> {
    mcp::stop(state.inner().clone()).await;
    let text = text_for_state(state.inner()).await;
    refresh_tray_menu(&app, text, false, false, state.audit.is_ready().await)
        .map_err(to_client_error)?;
    snapshot(state.inner()).await.map_err(to_client_error)
}

#[tauri::command]
pub async fn policy_check(
    state: State<'_, Arc<AppState>>,
    kind: DbKind,
    sql: String,
    max_rows: Option<u32>,
) -> Result<PolicyCheckResult, String> {
    let text = text_for_state(state.inner()).await;
    Ok(PolicyEngine::check_with_text(
        &kind,
        &sql,
        max_rows.unwrap_or(500).clamp(1, 5000),
        &text,
    ))
}

#[tauri::command]
pub fn minimize_main_window(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(to_client_error)
}

#[tauri::command]
pub fn hide_main_window(window: WebviewWindow) -> Result<(), String> {
    hide_main_window_to_tray(&window).map_err(to_client_error)
}

#[tauri::command]
pub fn start_window_drag(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(to_client_error)
}

#[tauri::command]
pub fn set_window_material_theme(
    window: WebviewWindow,
    dark: Option<bool>,
) -> Result<(bool, bool), String> {
    let theme = dark.map(|is_dark| {
        if is_dark {
            tauri::Theme::Dark
        } else {
            tauri::Theme::Light
        }
    });
    window.set_theme(theme).map_err(to_client_error)?;
    let mica_enabled = crate::apply_system_material(&window, dark)?;
    window
        .theme()
        .map(|effective_theme| (effective_theme == tauri::Theme::Dark, mica_enabled))
        .map_err(to_client_error)
}

#[tauri::command]
pub async fn open_project_homepage() -> Result<(), String> {
    tauri_plugin_opener::open_url("https://github.com/MingoZacwu/DataNexa", None::<&str>)
        .map_err(to_client_error)
}

#[tauri::command]
pub async fn open_project_site() -> Result<(), String> {
    tauri_plugin_opener::open_url("https://mingozacwu.github.io/datanexa-site/", None::<&str>)
        .map_err(to_client_error)
}

/// Open the repository issue chooser. The URL is kept here so the front end can
/// only ask for the project's own issue tracker, never an arbitrary location.
#[tauri::command]
pub async fn open_project_issues() -> Result<(), String> {
    tauri_plugin_opener::open_url(
        "https://github.com/MingoZacwu/DataNexa/issues/new/choose",
        None::<&str>,
    )
    .map_err(to_client_error)
}

/// Public documentation entry point. The base URL lives here (not in the front
/// end) so neither a command nor a menu item can ask the opener to visit
/// arbitrary locations; callers may only select an in-page chapter anchor.
pub(crate) const HELP_DOCS_URL: &str = "https://mingozacwu.github.io/datanexa-site/help.html";

/// Open the online help documentation, optionally deep-linked to a chapter
/// anchor (`#jdbc`, `#faq`, …). The anchor is reduced to the characters the
/// documentation pages emit, so it can never escape the fixed URL.
#[tauri::command]
pub fn open_project_help(anchor: Option<String>) -> Result<(), String> {
    let section: String = anchor
        .as_deref()
        .unwrap_or_default()
        .trim()
        .trim_start_matches('#')
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(64)
        .collect();

    let url = if section.is_empty() {
        HELP_DOCS_URL.to_string()
    } else {
        format!("{HELP_DOCS_URL}#{section}")
    };

    tauri_plugin_opener::open_url(url, None::<&str>).map_err(to_client_error)
}

/// Open the changelog page on the project site. The base URL is fixed here so
/// the front end cannot open arbitrary locations; the version only selects the
/// in-page anchor (`#v<version>`) and is reduced to the characters a version
/// tag can contain.
#[tauri::command]
pub fn open_project_changelog(version: Option<String>) -> Result<(), String> {
    const CHANGELOG_URL: &str = "https://mingozacwu.github.io/datanexa-site/changelog.html";

    let tag: String = version
        .as_deref()
        .unwrap_or_default()
        .trim()
        .trim_start_matches(['v', 'V'])
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
        .collect();

    let url = if tag.is_empty() {
        CHANGELOG_URL.to_string()
    } else {
        format!("{CHANGELOG_URL}#v{tag}")
    };

    tauri_plugin_opener::open_url(url, None::<&str>).map_err(to_client_error)
}

/// Triggered by the front-end when the main window becomes visible.
/// Performs an update check only if the 24h interval has elapsed since
/// the last attempt. Returns `Some(version)` when an update is available.
/// When the `updater` feature is disabled, this is a no-op returning `None`.
#[tauri::command]
pub async fn check_updates_if_due(app: AppHandle) -> Result<Option<String>, String> {
    #[cfg(feature = "updater")]
    {
        crate::updater::check_if_due(app)
            .await
            .map_err(to_client_error)
    }
    #[cfg(not(feature = "updater"))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub async fn check_app_update(app: AppHandle) -> Result<Option<AppUpdateInfo>, String> {
    #[cfg(feature = "updater")]
    {
        crate::updater::check_now(app)
            .await
            .map_err(to_client_error)
    }
    #[cfg(not(feature = "updater"))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub async fn install_app_update(app: AppHandle, version: String) -> Result<(), String> {
    #[cfg(feature = "updater")]
    {
        crate::updater::install_now(app, version)
            .await
            .map_err(to_client_error)
    }
    #[cfg(not(feature = "updater"))]
    {
        let _ = (app, version);
        Ok(())
    }
}

/// Return the cached JRE update result, refreshing it only when its 24-hour
/// check window has elapsed.
#[tauri::command]
pub async fn check_jdbc_runtime_update_if_due(app: AppHandle) -> Result<Option<String>, String> {
    #[cfg(feature = "updater")]
    {
        crate::updater::check_jre_if_due(app)
            .await
            .map_err(to_client_error)
    }
    #[cfg(not(feature = "updater"))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub fn open_project_releases() -> Result<(), String> {
    tauri_plugin_opener::open_url(
        "https://github.com/MingoZacwu/DataNexa/releases",
        None::<&str>,
    )
    .map_err(to_client_error)
}

/// Open the accelerator provider's site. The URL is fixed here so the front
/// end cannot use this command to open arbitrary locations.
#[tauri::command]
pub async fn open_github_acceleration_provider() -> Result<(), String> {
    tauri_plugin_opener::open_url("https://gh-proxy.com", None::<&str>).map_err(to_client_error)
}

/// Open the DataNexa application data directory in the system file manager.
/// The path is resolved on the Rust side so the front end cannot open
/// arbitrary locations.
#[tauri::command]
pub async fn open_data_directory(app: AppHandle) -> Result<(), String> {
    let data_dir = app.path().app_data_dir().map_err(to_client_error)?;
    tauri_plugin_opener::open_path(&data_dir, None::<&str>).map_err(to_client_error)
}

/// Persist a front end error or unhandled promise rejection into the debug log.
/// The message is sanitized before it is written so secrets embedded in error
/// text never reach the log file.
#[tauri::command]
pub fn log_frontend_event(kind: String, message: String) {
    // The sanitize pass allocates, so skip it entirely when logging is off.
    if !debug_log::is_enabled() {
        return;
    }
    let message = sanitize_text(&message);
    match kind.as_str() {
        "error" => debug_log::error("frontend", format_args!("{message}")),
        "info" => debug_log::info("frontend", format_args!("{message}")),
        _ => debug_log::warn("frontend", format_args!("{message}")),
    }
}

/// Open the folder holding the debug log files in the system file manager.
/// The path is resolved on the Rust side so the front end cannot open
/// arbitrary locations.
#[tauri::command]
pub async fn open_debug_log_directory(app: AppHandle) -> Result<(), String> {
    let log_dir = app
        .path()
        .app_data_dir()
        .map_err(to_client_error)?
        .join("logs");
    tauri_plugin_opener::open_path(&log_dir, None::<&str>).map_err(to_client_error)
}

async fn snapshot(state: &Arc<AppState>) -> anyhow::Result<AppSnapshot> {
    // Serialize collection so a slow older read can never receive a newer version.
    let mut sequence = state.snapshot_sequence.lock().await;
    *sequence += 1;
    let emergency_disconnect = state.is_emergency_disabled();
    let mut config = state.config.read().await.clone();
    if emergency_disconnect {
        for connection in &mut config.connections {
            connection.enabled = false;
        }
    }
    config.server.token = None;
    let audit_ready = state.audit.is_ready().await;
    if audit_ready {
        state
            .audit
            .trim(config.settings.audit_retention_days)
            .await?;
    }
    let mut audit_events = if audit_ready {
        state.audit.list().await?
    } else {
        Vec::new()
    };
    let audit_tokens = state.access.list_audit_info().await?;
    for event in &mut audit_events {
        if event.access_source == "plugin_api" {
            // Resolve the stored grant ID to its current name, including for older events.
            if let Some(grant) = event.token_id.as_deref().and_then(|id| state.plugin_access.get(id)) {
                event.token_name = Some(format!("{} / {}", grant.agent_name, grant.plugin_name));
                event.token_deleted = grant.is_deleted();
                event.token_enabled = grant.is_active();
            } else if state.plugin_access.is_available() && event.token_id.is_some() {
                event.token_deleted = true;
                event.token_enabled = false;
            }
            continue;
        }
        if let Some(info) = event
            .token_id
            .as_ref()
            .and_then(|id| audit_tokens.iter().find(|token| token.id == *id))
        {
            event.token_name = Some(info.name.clone());
            event.token_deleted = info.deleted;
            event.token_enabled = info.enabled;
        }
    }
    let access_tokens = state.access.list().await?;
    let pending_write_approvals = state.writes.pending_approvals().await;
    Ok(AppSnapshot {
        version: *sequence,
        server_status: mcp::status(state).await,
        emergency_disconnect,
        audit_events,
        tools: mcp::tool_infos(&config.tools),
        updater_enabled: cfg!(feature = "updater"),
        startup_error: state.mcp.read().await.startup_error.clone(),
        auto_start_status: startup::status(),
        audit_migration: state.audit.migration_state().await,
        access_tokens,
        pending_write_approvals,
        config,
    })
}

pub(crate) async fn record_startup_event(
    state: &Arc<AppState>,
    tool: &str,
    reason: String,
    elapsed: std::time::Duration,
) {
    debug_log::error(
        "startup",
        format_args!("{tool} failed after {}ms: {reason}", elapsed.as_millis()),
    );
    let retention_days = state.config.read().await.settings.audit_retention_days;
    let _ = state
        .audit
        .record_with_limit(
            None,
            None,
            tool,
            AuditStatus::Error,
            Some(sanitize_text(&reason)),
            Some(elapsed.as_millis().try_into().unwrap_or(u64::MAX)),
            None,
            None,
            retention_days,
        )
        .await;
}

/// Names of top-level settings keys whose serialized value differs between
/// two snapshots. Values are intentionally never returned.
fn changed_setting_keys(previous: &SettingsConfig, current: &SettingsConfig) -> Vec<String> {
    let (Ok(previous), Ok(current)) = (
        serde_json::to_value(previous),
        serde_json::to_value(current),
    ) else {
        return Vec::new();
    };
    let (Some(previous), Some(current)) = (previous.as_object(), current.as_object()) else {
        return Vec::new();
    };
    let mut changed = Vec::new();
    for key in current.keys() {
        if previous.get(key) != current.get(key) {
            changed.push(key.clone());
        }
    }
    changed.sort();
    changed
}

async fn commit_config<T>(
    state: &Arc<AppState>,
    update: impl FnOnce(&mut AppConfig) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    state
        .writes
        .invalidate_all()
        .await
        .map_err(|error| anyhow::anyhow!(error.message))?;
    let _transaction = state.config_transaction.write().await;
    state
        .writes
        .invalidate_all()
        .await
        .map_err(|error| anyhow::anyhow!(error.message))?;
    let mut candidate = state.config.read().await.clone();
    let result = update(&mut candidate)?;
    candidate.normalize_and_validate()?;
    persist_config_candidate(&state.store, &state.config, candidate).await?;
    drop(_transaction);
    state.plugin_access.emit_catalog_changed();
    Ok(result)
}

async fn commit_config_invalidating<T>(
    state: &Arc<AppState>,
    connection_ids: &[String],
    update: impl FnOnce(&mut AppConfig) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    for id in connection_ids {
        state
            .writes
            .invalidate_connection(id)
            .await
            .map_err(|error| anyhow::anyhow!(error.message))?;
    }
    let _transaction = state.config_transaction.write().await;
    for id in connection_ids {
        state
            .writes
            .invalidate_connection(id)
            .await
            .map_err(|error| anyhow::anyhow!(error.message))?;
    }
    let mut candidate = state.config.read().await.clone();
    let result = update(&mut candidate)?;
    candidate.normalize_and_validate()?;
    persist_invalidating_candidate(
        &state.store,
        &state.config,
        &state.db,
        &state.jdbc,
        candidate,
        connection_ids,
    )
    .await?;
    drop(_transaction);
    state.plugin_access.emit_catalog_changed();
    Ok(result)
}

async fn persist_invalidating_candidate(
    store: &crate::config::ConfigStore,
    current: &tokio::sync::RwLock<AppConfig>,
    db: &crate::db::DatabaseManager,
    jdbc: &crate::jdbc::JdbcManager,
    candidate: AppConfig,
    connection_ids: &[String],
) -> anyhow::Result<()> {
    store.save(&candidate)?;
    for connection_id in connection_ids {
        tokio::join!(
            db.close(connection_id),
            jdbc.close_connection(connection_id)
        );
    }
    *current.write().await = candidate;
    Ok(())
}

async fn persist_config_candidate(
    store: &crate::config::ConfigStore,
    current: &tokio::sync::RwLock<AppConfig>,
    candidate: AppConfig,
) -> anyhow::Result<()> {
    store.save(&candidate)?;
    *current.write().await = candidate;
    Ok(())
}

async fn find_connection(state: &Arc<AppState>, id: &str) -> anyhow::Result<ConnectionConfig> {
    state
        .config
        .read()
        .await
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("connection not found"))
}

fn transfer_path(path: &str) -> Result<&Path, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("A connection import or export file must be selected.".to_string());
    }
    Ok(Path::new(path))
}

fn next_import_connection_id(existing_ids: &mut HashSet<String>) -> String {
    loop {
        let id = format!("connection_{}", Uuid::new_v4().simple());
        if existing_ids.insert(id.clone()) {
            return id;
        }
    }
}

fn import_failure_with_rollback(
    context: &str,
    error: anyhow::Error,
    vault: &CredentialVault,
    credential_refs: &[String],
) -> String {
    let mut rollback_error = None;
    for credential_ref in credential_refs.iter().rev() {
        if let Err(error) = vault.delete(credential_ref) {
            rollback_error.get_or_insert(error);
        }
    }

    match rollback_error {
        Some(rollback_error) => format!(
            "{}: {}; credential rollback also failed: {}",
            context,
            to_client_error(error),
            to_client_error(rollback_error)
        ),
        None => format!("{}: {}", context, to_client_error(error)),
    }
}

fn append_importable_connection(
    candidate: &mut AppConfig,
    connection: ConnectionConfig,
    text: &BackendText,
    ensure_jdbc_bundle: impl FnOnce(&str) -> anyhow::Result<()>,
) -> bool {
    let connection = normalize_connection(connection);
    if validate_connection(&connection, text).is_err() {
        return false;
    }

    if connection.kind == DbKind::Jdbc {
        let Some(bundle_id) = connection.jdbc_bundle_id.as_deref() else {
            return false;
        };
        if ensure_jdbc_bundle(bundle_id).is_err() {
            return false;
        }
    }

    let mut next = candidate.clone();
    next.connections.push(connection);
    if next.normalize_and_validate().is_err() {
        return false;
    }
    *candidate = next;
    true
}

fn validate_connection(connection: &ConnectionConfig, text: &BackendText) -> anyhow::Result<()> {
    let id_re = Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]{1,63}$").expect("valid connection id regex");
    if !id_re.is_match(&connection.id) {
        return Err(anyhow::anyhow!(text.connection_id_invalid()));
    }
    if connection.name.trim().is_empty() {
        return Err(anyhow::anyhow!(text.connection_name_required()));
    }
    if connection.kind != DbKind::Jdbc && connection.database.trim().is_empty() {
        return Err(anyhow::anyhow!(text.database_required()));
    }
    if matches!(connection.kind, DbKind::Mysql | DbKind::Postgres)
        && connection
            .host
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
    {
        return Err(anyhow::anyhow!(text.host_required()));
    }
    if connection.kind == DbKind::Jdbc {
        if connection
            .jdbc_bundle_id
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
        {
            return Err(anyhow::anyhow!(text.jdbc_driver_required()));
        }
        if !connection
            .jdbc_url
            .as_deref()
            .is_some_and(|value| value.trim().starts_with("jdbc:"))
        {
            return Err(anyhow::anyhow!(text.jdbc_url_required()));
        }
    }
    Ok(())
}

fn normalize_connection(mut connection: ConnectionConfig) -> ConnectionConfig {
    connection.name = connection.name.trim().to_string();
    connection.database = connection.database.trim().to_string();
    connection.max_rows = connection.max_rows.clamp(1, 5000);
    connection.query_timeout_ms = connection.query_timeout_ms.clamp(500, 60000);
    connection.max_connections = connection.max_connections.clamp(1, 3);
    connection.max_result_bytes = connection.max_result_bytes.clamp(
        crate::config::MIN_RESULT_BYTES,
        crate::config::MAX_RESULT_BYTES,
    );

    if connection.kind == DbKind::Sqlite {
        connection.host = None;
        connection.port = None;
        connection.username = None;
        connection.ssl_mode = None;
        connection.jdbc_bundle_id = None;
        connection.jdbc_url = None;
        connection.jdbc_driver_class = None;
    } else if matches!(connection.kind, DbKind::Mysql | DbKind::Postgres)
        && connection.port.is_none()
    {
        connection.port = default_port(&connection.kind);
    }

    if connection.kind == DbKind::Jdbc {
        connection.database.clear();
        connection.host = None;
        connection.port = None;
        connection.ssl_mode = None;
    } else if connection.kind != DbKind::Sqlite {
        connection.jdbc_bundle_id = None;
        connection.jdbc_url = None;
        connection.jdbc_driver_class = None;
    }

    connection.host = connection
        .host
        .map(|host| host.trim().to_string())
        .filter(|host| !host.is_empty());
    connection.username = connection
        .username
        .map(|username| username.trim().to_string())
        .filter(|username| !username.is_empty());
    connection.ssl_mode = connection
        .ssl_mode
        .map(|ssl_mode| ssl_mode.trim().to_ascii_lowercase())
        .filter(|ssl_mode| !ssl_mode.is_empty());
    connection.jdbc_bundle_id = connection
        .jdbc_bundle_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    connection.jdbc_url = connection
        .jdbc_url
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    connection.jdbc_driver_class = connection
        .jdbc_driver_class
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    connection
}

fn normalize_settings(mut settings: SettingsConfig) -> SettingsConfig {
    settings.audit_retention_days =
        crate::audit::normalize_retention_days(settings.audit_retention_days);
    settings.language = settings.language.trim().to_string();
    // Keep the setting empty when it is not an explicit choice so the frontend
    // can fall back to the system locale.
    if settings.language != "zh-CN" && settings.language != "en" {
        settings.language.clear();
    }
    settings.jdbc_java_home = settings
        .jdbc_java_home
        .take()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    settings.auto_circuit_breaker_window_minutes = clamp_with_log(
        "settings",
        "auto_circuit_breaker_window_minutes",
        settings.auto_circuit_breaker_window_minutes,
        1,
        60,
    );
    settings.auto_circuit_breaker_threshold = clamp_with_log(
        "settings",
        "auto_circuit_breaker_threshold",
        settings.auto_circuit_breaker_threshold,
        1,
        50,
    );
    settings
}

async fn text_for_state(state: &Arc<AppState>) -> BackendText {
    let language = state.config.read().await.settings.language.clone();
    backend_text(&language)
}

fn to_client_error(error: impl std::fmt::Display) -> String {
    sanitize_text(&error.to_string())
}

fn to_jdbc_client_error(error: impl std::fmt::Display, text: &BackendText) -> String {
    text.jdbc_error(&sanitize_text(&error.to_string()))
}

pub(crate) fn sanitize_text(text: &str) -> String {
    let text = Regex::new(r"(?i)((?:[A-Za-z][A-Za-z0-9+.-]*:)+//)([^/@\s:]+):([^/@\s]+)@")
        .expect("valid JDBC URL sanitizer regex")
        .replace_all(text, "$1$2:REDACTED@");
    let text = Regex::new(r"(?i)(password|passwd|pwd|token|secret)=([^&\s]+)")
        .expect("valid secret sanitizer regex")
        .replace_all(&text, "$1=REDACTED")
        .to_string();
    text.replace('\n', " ")
}

/// Upper bound for sanitized error strings. They are copied into MCP responses
/// and the audit store, where an unbounded driver message is only noise.
const SANITIZED_ERROR_MAX_CHARS: usize = 600;

/// Credential sanitizer for messages leaving the Rust side as errors. It applies
/// the same rules as [`sanitize_text`] so a driver error cannot be redacted on
/// one path and leak on another, and bounds the length on top of that.
pub(crate) fn sanitize_error(value: impl std::fmt::Display) -> String {
    let text = value.to_string();
    let text = Regex::new(r"(?i)((?:[A-Za-z][A-Za-z0-9+.-]*:)+//)([^/@\s:]+):([^/@\s]+)@")
        .expect("valid JDBC URL sanitizer regex")
        .replace_all(&text, "$1$2:REDACTED@");
    let text = Regex::new(r"(?i)(password|passwd|pwd|token|secret)=([^&;\s]+)")
        .expect("valid secret sanitizer regex")
        .replace_all(&text, "$1=REDACTED")
        .chars()
        .filter(|value| !matches!(value, '\r' | '\n' | '\t'))
        .take(SANITIZED_ERROR_MAX_CHARS)
        .collect::<String>();
    text.trim().to_string()
}

/// Driver messages can echo SQL literals without quotes. In redaction mode
/// retain only structured error codes and application-owned summaries.
pub(crate) fn database_error_summary(error: &anyhow::Error, redact: bool) -> String {
    if !redact {
        return sanitize_error(error);
    }
    for source in error.chain() {
        if let Some(missing) = source.downcast_ref::<crate::db::TableNotFoundError>() {
            return missing.to_string();
        }
        if let Some(sqlx::Error::Database(database)) = source.downcast_ref::<sqlx::Error>() {
            if let Some(code) = database.code().filter(|code| {
                !code.is_empty()
                    && code.len() <= 8
                    && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) {
                return format!("Database operation failed (code={code}); details redacted");
            }
        }
        if let Some(jdbc) = source.downcast_ref::<crate::jdbc::SidecarError>() {
            let code = match jdbc.code.as_str() {
                "authentication_failed" => "authentication_failed",
                "connection_lost" => "connection_lost",
                "jdbc_error" => "jdbc_error",
                "table_not_found" => "table_not_found",
                "ambiguous_table" => "ambiguous_table",
                _ => "sidecar_error",
            };
            return format!("JDBC operation failed (code={code}); details redacted");
        }
        if source.is::<tokio::time::error::Elapsed>() {
            return "Database operation timed out".to_string();
        }
    }
    match error.to_string().as_str() {
        "MCP request cancelled; database session closed" | "JDBC session cancelled" => {
            "MCP request cancelled; database session closed".to_string()
        }
        "JDBC operation timed out" => "Database operation timed out".to_string(),
        _ => "Database operation failed; details redacted".to_string(),
    }
}

fn format_diagnostics_for_client(
    diagnostics: &ConnectionDiagnostics,
    text: &BackendText,
) -> String {
    let host = diagnostics.host.as_deref().unwrap_or("-");
    let port = diagnostics
        .port
        .map(|port| port.to_string())
        .unwrap_or_else(|| "-".to_string());
    let username = diagnostics.username.as_deref().unwrap_or("-");
    let ssl_mode = diagnostics.ssl_mode.as_deref().unwrap_or("default");
    let hint = diagnostics
        .hint
        .as_deref()
        .unwrap_or_else(|| text.no_extra_hint());

    text.diagnostics_for_client(ConnectionDiagnosticText {
        database_type: &diagnostics.database_type,
        host,
        port: &port,
        database: &diagnostics.database,
        username,
        credential: &diagnostics.credential_state,
        ssl_mode,
        timeout_ms: diagnostics.query_timeout_ms,
        pool_size: diagnostics.max_connections,
        hint,
    })
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost")
}

fn validate_password_input(clear_password: bool, password: Option<&str>) -> Result<(), String> {
    if clear_password && password.is_some_and(|password| !password.is_empty()) {
        return Err("clear_password cannot be combined with a non-empty password".to_string());
    }
    Ok(())
}

fn removed_credential_ref(
    existing_ref: Option<String>,
    candidate: &ConnectionConfig,
) -> Option<String> {
    candidate
        .credential_ref
        .is_none()
        .then_some(existing_ref)
        .flatten()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn password_clear_and_update_are_mutually_exclusive() {
        assert!(validate_password_input(true, Some("TEST_SECRET")).is_err());
        assert!(validate_password_input(true, None).is_ok());
        assert!(validate_password_input(true, Some("")).is_ok());
        assert!(validate_password_input(false, Some("TEST_SECRET")).is_ok());
    }

    #[tokio::test]
    async fn failed_config_save_does_not_publish_candidate() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let invalid_target = directory.path().join("config-target");
        fs::create_dir(&invalid_target).expect("directory target");
        let store = crate::config::ConfigStore::for_test(invalid_target);
        let current = tokio::sync::RwLock::new(AppConfig::default());
        let mut candidate = AppConfig::default();
        candidate.server.require_token = false;

        assert!(persist_config_candidate(&store, &current, candidate)
            .await
            .is_err());
        assert!(current.read().await.server.require_token);
    }

    #[tokio::test]
    async fn failed_connection_mutation_does_not_invalidate_any_pool() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let invalid_target = directory.path().join("config-target");
        fs::create_dir(&invalid_target).expect("directory target");
        let store = crate::config::ConfigStore::for_test(invalid_target);
        let current = tokio::sync::RwLock::new(AppConfig::default());
        let db = crate::db::DatabaseManager::default();
        let ids = ["upsert", "delete", "disable", "disable_all"]
            .map(str::to_string)
            .to_vec();

        assert!(persist_invalidating_candidate(
            &store,
            &current,
            &db,
            &crate::jdbc::JdbcManager::for_test(),
            AppConfig::default(),
            &ids,
        )
        .await
        .is_err());
        for id in ids {
            assert_eq!(db.generation_for_test(&id).await, 0);
        }
        assert!(current.read().await.server.require_token);
    }

    #[test]
    fn remote_to_sqlite_transition_schedules_old_credential_cleanup() {
        let mut config = AppConfig::default();
        config.connections.push(ConnectionConfig {
            id: "transition_db".to_string(),
            name: "Transition".to_string(),
            kind: DbKind::Sqlite,
            enabled: true,
            database: "local.db".to_string(),
            host: Some("localhost".to_string()),
            port: Some(5432),
            username: Some("readonly".to_string()),
            credential_ref: Some("vault://transition_db".to_string()),
            ssl_mode: None,
            jdbc_bundle_id: None,
            jdbc_url: None,
            jdbc_driver_class: None,
            max_rows: 100,
            query_timeout_ms: 1_000,
            max_connections: 1,
            max_result_bytes: default_max_result_bytes(),
            write_enabled: false,
            write_tables: Vec::new(),
        });
        config
            .normalize_and_validate()
            .expect("SQLite transition normalizes");
        assert_eq!(
            removed_credential_ref(
                Some("vault://transition_db".to_string()),
                &config.connections[0]
            )
            .as_deref(),
            Some("vault://transition_db")
        );
    }

    #[test]
    fn connection_import_skips_jdbc_connection_with_missing_driver() {
        let text = backend_text("en");
        let mut candidate = AppConfig::default();
        let sqlite = ConnectionConfig {
            id: "imported_sqlite".to_string(),
            name: "Imported SQLite".to_string(),
            kind: DbKind::Sqlite,
            enabled: true,
            database: "imported.db".to_string(),
            host: None,
            port: None,
            username: None,
            credential_ref: None,
            ssl_mode: None,
            jdbc_bundle_id: None,
            jdbc_url: None,
            jdbc_driver_class: None,
            max_rows: 100,
            query_timeout_ms: 1_000,
            max_connections: 1,
            max_result_bytes: default_max_result_bytes(),
            write_enabled: false,
            write_tables: Vec::new(),
        };
        let jdbc = ConnectionConfig {
            id: "imported_jdbc".to_string(),
            name: "Imported JDBC".to_string(),
            kind: DbKind::Jdbc,
            enabled: true,
            database: String::new(),
            host: None,
            port: None,
            username: None,
            credential_ref: None,
            ssl_mode: None,
            jdbc_bundle_id: Some("missing-driver".to_string()),
            jdbc_url: Some("jdbc:vendor://localhost/database".to_string()),
            jdbc_driver_class: None,
            max_rows: 100,
            query_timeout_ms: 1_000,
            max_connections: 1,
            max_result_bytes: default_max_result_bytes(),
            write_enabled: false,
            write_tables: Vec::new(),
        };

        assert!(append_importable_connection(
            &mut candidate,
            sqlite,
            &text,
            |_| Ok(())
        ));
        assert!(!append_importable_connection(
            &mut candidate,
            jdbc,
            &text,
            |_| Err(anyhow::anyhow!("JDBC driver bundle was not found"))
        ));
        assert_eq!(candidate.connections.len(), 1);
        assert_eq!(candidate.connections[0].id, "imported_sqlite");
    }
}
