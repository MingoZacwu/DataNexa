use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{uri::Authority, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use tauri::Emitter;
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::audit::{AuditActor, AuditSql, AuditStatus};
use crate::commands::{database_error_summary, sanitize_error};
use crate::config::{
    is_tool_enabled, ConnectionConfig, DbKind, ServerConfig, ToolConfig, MCP_TOOL_NAMES,
    WRITE_STATUS_TOOL, WRITE_SUBMIT_TOOL, WRITE_TARGETS_TOOL,
};
use crate::db::{ColumnInfo, QueryResult, TableInfo};
use crate::i18n::{backend_text, BackendText};
use crate::policy::PolicyCheckResult;
use crate::state::AppState;
use crate::tool_execution::{acquire_execution_permits, ExecutionFailure};
use crate::write_operations::{WriteOperationStatus, WriteStatus};

#[derive(Default)]
pub struct McpRuntime {
    pub running: bool,
    pub(crate) transition: Option<&'static str>,
    pub started_at: Option<DateTime<Utc>>,
    pub bound_endpoint: Option<String>,
    pub shutdown: Option<oneshot::Sender<()>>,
    pub generation: u64,
    pub task: Option<JoinHandle<()>>,
    pub startup_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub running: bool,
    pub endpoint: String,
    pub started_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Clone, Serialize)]
struct McpToolCallCompletedPayload {
    failed: bool,
}

struct McpToolCallResult {
    response: Value,
    denied: bool,
}

pub(crate) struct ReadConnection {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: DbKind,
    enabled: bool,
    pub(crate) max_rows: u32,
    pub(crate) query_timeout_ms: u64,
    pub(crate) max_result_bytes: usize,
}

impl From<&ConnectionConfig> for ReadConnection {
    fn from(connection: &ConnectionConfig) -> Self {
        Self {
            id: connection.id.clone(),
            name: connection.name.clone(),
            kind: connection.kind.clone(),
            enabled: connection.enabled,
            max_rows: connection.max_rows,
            query_timeout_ms: connection.query_timeout_ms,
            max_result_bytes: connection.max_result_bytes,
        }
    }
}

pub(crate) enum ReadToolOutput {
    Connections(Vec<ReadConnection>),
    Schema(Vec<TableInfo>),
    Columns(Vec<ColumnInfo>),
    SampleRows(QueryResult),
    ReadonlySql(PolicyCheckResult, Option<QueryResult>),
    ExplainSql(PolicyCheckResult, Option<QueryResult>),
    PolicyCheck(PolicyCheckResult),
    Unsupported {
        tool: &'static str,
        connection_id: String,
        reason: &'static str,
    },
}

pub(crate) struct ReadToolOutcome {
    pub(crate) output: ReadToolOutput,
    denied: bool,
}

#[derive(Clone)]
struct McpHttpState {
    app: Arc<AppState>,
    rate_limit: Arc<Mutex<ToolRateLimit>>,
}

fn execution_rpc_error(error: ExecutionFailure) -> (i32, String) {
    let (code, message) = match error {
        ExecutionFailure::GlobalTimeout => (-32000, "tools/call concurrency limit exceeded"),
        ExecutionFailure::GlobalClosed => (-32603, "MCP concurrency controller is unavailable"),
        ExecutionFailure::ConnectionReconfiguring => {
            (-32000, "connection concurrency configuration is changing")
        }
        ExecutionFailure::ConnectionTimeout => (-32000, "connection concurrency limit exceeded"),
        ExecutionFailure::ConnectionClosed => {
            (-32603, "connection concurrency controller is unavailable")
        }
    };
    (code, message.to_string())
}

/// Upper bound for a `datanexa_get_write_status` long-poll. It stays well
/// below common MCP client timeouts, so the tool call always returns; the
/// caller can poll again if the request is still pending.
const MAX_WRITE_STATUS_WAIT_MS: u64 = 10_000;
const TOOL_RATE_PER_SECOND: f64 = 2.0;
const TOOL_RATE_BURST: f64 = 20.0;
const MAX_MCP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_MCP_RESULT_BYTES: usize = MAX_MCP_RESPONSE_BYTES - 64 * 1024;
const MCP_TOOL_CALL_COMPLETED_EVENT: &str = "mcp://tool-call-completed";
const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] =
    ["2025-03-26", "2025-06-18", LATEST_PROTOCOL_VERSION];

struct ToolRateLimit {
    tokens: f64,
    updated_at: Instant,
}

impl ToolRateLimit {
    fn new() -> Self {
        Self {
            tokens: TOOL_RATE_BURST,
            updated_at: Instant::now(),
        }
    }

    fn try_acquire(&mut self) -> bool {
        let now = Instant::now();
        self.tokens = (self.tokens
            + now.duration_since(self.updated_at).as_secs_f64() * TOOL_RATE_PER_SECOND)
            .min(TOOL_RATE_BURST);
        self.updated_at = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: RpcId,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Clone, Default)]
enum RpcId {
    #[default]
    Missing,
    Present(Value),
}

impl<'de> Deserialize<'de> for RpcId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Value::deserialize(deserializer).map(Self::Present)
    }
}

pub async fn status(app: &Arc<AppState>) -> ServerStatus {
    let config = app.config.read().await;
    let runtime = app.mcp.read().await;
    status_from(&config.server, &runtime)
}

pub async fn start(app: Arc<AppState>) -> anyhow::Result<ServerStatus> {
    if !app.audit.is_ready().await {
        return Err(anyhow::anyhow!(
            "Audit log migration must finish before the MCP server can start."
        ));
    }
    if app.config.read().await.server.require_token {
        app.access
            .ensure_available()
            .await
            .map_err(|error| anyhow::anyhow!("Access control storage is unavailable: {error}"))?;
    }
    let _lifecycle = app.mcp_lifecycle.lock().await;
    if !app.mcp.read().await.running {
        app.mcp.write().await.transition = Some("mcp_starting");
    }
    let result = start_locked(app.clone()).await;
    let mut runtime = app.mcp.write().await;
    runtime.transition = None;
    if result.is_ok() {
        runtime.startup_error = None;
    }
    result
}

async fn start_locked(app: Arc<AppState>) -> anyhow::Result<ServerStatus> {
    let config = app.config.read().await.server.clone();
    if !is_local_host(&config.host) {
        return Err(anyhow::anyhow!(
            "The MCP listen address must be 127.0.0.1 or localhost."
        ));
    }

    if app.mcp.read().await.running {
        return Ok(status(&app).await);
    }

    let address = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&address).await?;
    activate_listener(app, &config, listener).await
}

async fn activate_listener(
    app: Arc<AppState>,
    config: &ServerConfig,
    listener: tokio::net::TcpListener,
) -> anyhow::Result<ServerStatus> {
    let local_addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let router = mcp_router(app.clone());

    let mut runtime = app.mcp.write().await;
    app.renew_mcp_cancellation().await;
    runtime.generation = runtime.generation.wrapping_add(1);
    let generation = runtime.generation;
    let cleanup_app = app.clone();
    let task = tokio::spawn(async move {
        let result = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;

        if let Err(error) = result {
            crate::debug_log::error(
                "mcp",
                format_args!("MCP server stopped with error: {error}"),
            );
        }
        let mut runtime = cleanup_app.mcp.write().await;
        if runtime.generation == generation {
            cleanup_app.mcp_cancellation.read().await.cancel();
            runtime.running = false;
            runtime.started_at = None;
            runtime.bound_endpoint = None;
            runtime.shutdown = None;
        }
    });

    runtime.running = true;
    runtime.transition = None;
    runtime.started_at = Some(Utc::now());
    runtime.bound_endpoint = Some(format!("http://{}:{}/mcp", config.host, local_addr.port()));
    runtime.shutdown = Some(shutdown_tx);
    runtime.task = Some(task);
    crate::debug_log::info(
        "mcp",
        format_args!(
            "MCP server started (endpoint=http://{}:{}/mcp)",
            config.host,
            local_addr.port()
        ),
    );
    Ok(status_from(config, &runtime))
}

fn mcp_router(app: Arc<AppState>) -> Router {
    let state = McpHttpState {
        app,
        rate_limit: Arc::new(Mutex::new(ToolRateLimit::new())),
    };
    Router::new()
        .route("/mcp", get(handle_mcp_get).post(handle_mcp_post))
        .with_state(state)
}

pub async fn stop(app: Arc<AppState>) -> ServerStatus {
    let _lifecycle = app.mcp_lifecycle.lock().await;
    stop_locked(&app).await;
    // Keep the stopped generation cancelled until a listener is activated.
    app.mcp.write().await.startup_error = None;
    status(&app).await
}

async fn stop_locked(app: &Arc<AppState>) {
    crate::debug_log::info("mcp", format_args!("MCP server stopping"));
    app.mcp.write().await.transition = Some("mcp_stopping");
    app.close_database_sessions().await;
    let mut runtime = app.mcp.write().await;
    runtime.generation = runtime.generation.wrapping_add(1);
    if let Some(shutdown) = runtime.shutdown.take() {
        let _ = shutdown.send(());
    }
    runtime.running = false;
    runtime.started_at = None;
    runtime.bound_endpoint = None;
    let task = runtime.task.take();
    drop(runtime);
    if let Some(mut task) = task {
        if tokio::time::timeout(Duration::from_secs(5), &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
    app.mcp.write().await.transition = None;
}

pub async fn reconfigure(
    app: Arc<AppState>,
    mut server: ServerConfig,
) -> anyhow::Result<ServerStatus> {
    let _lifecycle = app.mcp_lifecycle.lock().await;
    let old_config = app.config.read().await.server.clone();
    server.host = server.host.trim().to_ascii_lowercase();
    server.token = old_config.token.clone();

    let mut validation_candidate = app.config.read().await.clone();
    validation_candidate.server = server.clone();
    validation_candidate.normalize_and_validate()?;
    server = validation_candidate.server.clone();

    let address_changed = old_config.host != server.host || old_config.port != server.port;
    let mcp_changed = address_changed || old_config.require_token != server.require_token;
    let plugin_listener = if old_config.plugin_port() != server.plugin_port() {
        Some(crate::plugin_api::prepare(server.plugin_port()).await?)
    } else {
        None
    };
    if mcp_changed {
        app.writes.invalidate_all().await?;
    }
    let running = app.mcp.read().await.running;
    if !running || !address_changed {
        persist_server_config(&app, server, mcp_changed).await?;
        if let Some(listener) = plugin_listener {
            crate::plugin_api::apply(&app, listener).await;
        }
        return Ok(status(&app).await);
    }

    let candidate_address = format!("{}:{}", server.host, server.port);
    let mut stopped_for_overlap = false;
    let candidate_listener = match tokio::net::TcpListener::bind(&candidate_address).await {
        Ok(listener) => listener,
        Err(primary_error) if old_config.port == server.port => {
            stop_locked(&app).await;
            stopped_for_overlap = true;
            match tokio::net::TcpListener::bind(&candidate_address).await {
                Ok(listener) => listener,
                Err(bind_error) => {
                    let rollback_address = format!("{}:{}", old_config.host, old_config.port);
                    return match tokio::net::TcpListener::bind(&rollback_address).await {
                        Ok(listener) => {
                            activate_listener(app.clone(), &old_config, listener).await?;
                            Err(anyhow::anyhow!(
                                "MCP address change failed: {primary_error}; after stopping the old listener: {bind_error}"
                            ))
                        }
                        Err(rollback_error) => Err(anyhow::anyhow!(
                            "MCP address change failed: {primary_error}; retry failed: {bind_error}; rollback failed: {rollback_error}"
                        )),
                    };
                }
            }
        }
        Err(error) => return Err(error.into()),
    };

    if let Err(save_error) = persist_server_config(&app, server.clone(), true).await {
        drop(candidate_listener);
        if stopped_for_overlap {
            let rollback_address = format!("{}:{}", old_config.host, old_config.port);
            return match tokio::net::TcpListener::bind(&rollback_address).await {
                Ok(listener) => {
                    activate_listener(app.clone(), &old_config, listener).await?;
                    Err(save_error)
                }
                Err(rollback_error) => Err(anyhow::anyhow!(
                    "server config save failed: {save_error}; listener rollback failed: {rollback_error}"
                )),
            };
        }
        return Err(save_error);
    }

    if !stopped_for_overlap {
        stop_locked(&app).await;
    }
    let status = activate_listener(app.clone(), &server, candidate_listener).await;
    if let Some(listener) = plugin_listener {
        crate::plugin_api::apply(&app, listener).await;
    }
    status
}

async fn persist_server_config(app: &Arc<AppState>, server: ServerConfig, mcp_changed: bool) -> anyhow::Result<()> {
    let _transaction = app.config_transaction.write().await;
    if mcp_changed {
        app.writes.invalidate_all().await?;
    }
    let mut candidate = app.config.read().await.clone();
    candidate.server = server;
    candidate.normalize_and_validate()?;
    app.store.save(&candidate)?;
    *app.config.write().await = candidate;
    Ok(())
}

fn status_from(config: &ServerConfig, runtime: &McpRuntime) -> ServerStatus {
    ServerStatus {
        running: runtime.running,
        endpoint: runtime
            .bound_endpoint
            .clone()
            .unwrap_or_else(|| format!("http://{}:{}/mcp", config.host, config.port)),
        started_at: runtime.started_at,
    }
}

async fn handle_mcp_get(State(state): State<McpHttpState>, headers: HeaderMap) -> Response {
    match validate_request(state.app.clone(), &headers).await {
        Ok(_) => (
            StatusCode::METHOD_NOT_ALLOWED,
            "MCP GET streaming is not enabled",
        )
            .into_response(),
        Err(response) => response,
    }
}

async fn handle_mcp_post(
    State(state): State<McpHttpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match validate_request(state.app.clone(), &headers).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    if let Err(response) = validate_transport_headers(&headers) {
        return response;
    }

    let value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(_) => return rpc_error(Value::Null, -32700, "Parse error"),
    };
    if !value.is_object() {
        return rpc_error(Value::Null, -32600, "Invalid Request");
    }
    let request = match serde_json::from_value::<JsonRpcRequest>(value) {
        Ok(request) => request,
        Err(_) => return rpc_error(Value::Null, -32600, "Invalid Request"),
    };

    let (notification, id) = match request.id {
        RpcId::Missing => (true, Value::Null),
        RpcId::Present(id) => (false, id),
    };
    if request.jsonrpc != "2.0" {
        return rpc_error(id, -32600, "jsonrpc must be exactly 2.0");
    }
    if request.method != "initialize" {
        if let Err(response) = validate_protocol_header(&headers) {
            return response;
        }
    }

    let result: Result<Value, (i32, String)> = match request.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": negotiated_protocol_version(request.params.as_ref()),
            "serverInfo": {
                "name": "datanexa",
                "version": env!("CARGO_PKG_VERSION")
            },
            "capabilities": {
                "tools": {}
            },
            "instructions": "DataNexa writes are asynchronous. datanexa_submit_write returns a receipt immediately; approval happens in the DataNexa desktop app. If the status is pending, ask the user to approve, then call datanexa_get_write_status with wait_ms=5000. Never resubmit the same logical write with a new idempotency key; rewording the reason does not create a new request. After rejected or expired, a new attempt needs a new key."
        })),
        "notifications/initialized" => Ok(Value::Null),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let config = state.app.config.read().await.clone();
            let mut visible = tools_for_actor(&config.tools, &actor);
            if config.server.require_token && actor.source == "token" {
                if let Some(token_id) = actor.token_id.as_deref() {
                    if is_tool_enabled(&config.tools, WRITE_STATUS_TOOL)
                        && actor.allows_tool(WRITE_STATUS_TOOL)
                        && state
                            .app
                            .access
                            .allows_write_status(token_id)
                            .await
                            .unwrap_or(false)
                    {
                        visible.push(write_status_tool());
                    }
                    if is_tool_enabled(&config.tools, WRITE_TARGETS_TOOL)
                        && actor.allows_tool(WRITE_TARGETS_TOOL)
                    {
                        visible.push(write_targets_tool());
                    }
                    if is_tool_enabled(&config.tools, WRITE_SUBMIT_TOOL)
                        && actor.allows_tool(WRITE_SUBMIT_TOOL)
                        && !state.app.is_emergency_disabled()
                    {
                        for connection in &config.connections {
                            if !connection.enabled
                                || !connection.write_enabled
                                || connection.write_tables.is_empty()
                                || connection.kind == DbKind::Jdbc
                                || !actor.allows_connection(&connection.id)
                            {
                                continue;
                            }
                            let insert = state
                                .app
                                .access
                                .allows_write(token_id, &connection.id, "insert")
                                .await
                                .unwrap_or(false);
                            let update = state
                                .app
                                .access
                                .allows_write(token_id, &connection.id, "update")
                                .await
                                .unwrap_or(false);
                            let delete = state
                                .app
                                .access
                                .allows_write(token_id, &connection.id, "delete")
                                .await
                                .unwrap_or(false);
                            if insert || update || delete {
                                visible.push(write_submit_tool());
                                break;
                            }
                        }
                    }
                }
            }
            Ok(json!({ "tools": visible }))
        }
        "tools/call" => handle_tool_call(&state, actor, request.params).await,
        _ => Err((-32601, "Method not found".to_string())),
    };

    if notification {
        return StatusCode::ACCEPTED.into_response();
    }

    let result = if request.method == "tools/call"
        && protocol_version_header(&headers).is_none_or(|version| version == "2025-03-26")
    {
        result.map(strip_unsupported_structured_content)
    } else {
        result
    };

    match result {
        Ok(value) => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": value
        }))
        .into_response(),
        Err((code, message)) => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message
            }
        }))
        .into_response(),
    }
}

fn rpc_error(id: Value, code: i32, message: &str) -> Response {
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    }))
    .into_response()
}

fn negotiated_protocol_version(params: Option<&Value>) -> &'static str {
    params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str)
        .and_then(|version| {
            SUPPORTED_PROTOCOL_VERSIONS
                .into_iter()
                .find(|supported| *supported == version)
        })
        .unwrap_or(LATEST_PROTOCOL_VERSION)
}

#[allow(clippy::result_large_err)]
fn validate_transport_headers(headers: &HeaderMap) -> Result<(), Response> {
    let content_type = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type
        .split(';')
        .next()
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        )
            .into_response());
    }
    let accept = headers
        .get("accept")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !(accept.contains("application/json") && accept.contains("text/event-stream")) {
        return Err((
            StatusCode::NOT_ACCEPTABLE,
            "Accept must include application/json and text/event-stream",
        )
            .into_response());
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
fn validate_protocol_header(headers: &HeaderMap) -> Result<(), Response> {
    let Some(version) = protocol_version_header(headers) else {
        // Older HTTP MCP clients did not send this header. Treat them as the
        // deprecated 2025-03-26 transport for interoperability.
        return Ok(());
    };
    if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
        return Err((StatusCode::BAD_REQUEST, "Unsupported MCP-Protocol-Version").into_response());
    }
    Ok(())
}

fn protocol_version_header(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("mcp-protocol-version")
        .and_then(|value| value.to_str().ok())
}

fn strip_unsupported_structured_content(mut result: Value) -> Value {
    if let Some(object) = result.as_object_mut() {
        object.remove("structuredContent");
    }
    result
}

#[allow(clippy::result_large_err)]
async fn validate_request(app: Arc<AppState>, headers: &HeaderMap) -> Result<AuditActor, Response> {
    let config = {
        let config = app.config.read().await;
        config.server.clone()
    };
    let host = headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !is_local_authority(host) {
        return Err((StatusCode::FORBIDDEN, "Host is not allowed").into_response());
    }

    if let Some(origin) = headers.get("origin").and_then(|value| value.to_str().ok()) {
        if !is_local_origin(origin) {
            return Err((StatusCode::FORBIDDEN, "Origin is not allowed").into_response());
        }
    }

    if config.require_token {
        let provided = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or_default();
        let identity = app.access.authenticate(provided).await.map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Access control storage is unavailable",
            )
                .into_response()
        })?;
        if let Some(identity) = identity {
            let mut actor = AuditActor::token_with_permissions(
                identity.token_id,
                identity.denied_connections,
                identity.denied_tools,
            );
            actor.authentication_fingerprint = Some(identity.authentication_fingerprint);
            return Ok(actor);
        }
        // Never log the supplied token value itself, only the outcome.
        crate::debug_log::warn(
            "mcp_auth",
            format_args!("MCP request rejected: missing or invalid bearer token"),
        );
        return Err((StatusCode::UNAUTHORIZED, "Missing or invalid bearer token").into_response());
    }
    Ok(AuditActor::unauthenticated())
}

async fn handle_tool_call(
    state: &McpHttpState,
    actor: AuditActor,
    params: Option<Value>,
) -> Result<Value, (i32, String)> {
    let status_query = params
        .as_ref()
        .and_then(|params| params.get("name"))
        .and_then(Value::as_str)
        == Some(WRITE_STATUS_TOOL);
    if state.app.is_emergency_disabled() && !status_query {
        return Err((-32001, "MCP emergency disconnect is active".to_string()));
    }
    let cancellation = state.app.mcp_cancellation_token().await;
    handle_active_tool_call(state, actor, params, cancellation).await
}

async fn handle_active_tool_call(
    state: &McpHttpState,
    actor: AuditActor,
    params: Option<Value>,
    cancellation: CancellationToken,
) -> Result<Value, (i32, String)> {
    let params = params.unwrap_or_else(|| json!({}));
    let Some(params_object) = params.as_object() else {
        return Err((-32602, "tools/call params must be an object".to_string()));
    };
    if params_object.get("name").and_then(Value::as_str).is_none() {
        return Err((-32602, "tools/call requires a tool name".to_string()));
    }
    if params_object
        .get("arguments")
        .is_some_and(|arguments| !arguments.is_object())
    {
        return Err((-32602, "tools/call arguments must be an object".to_string()));
    }

    if !state.rate_limit.lock().await.try_acquire() {
        crate::debug_log::warn(
            "mcp",
            format_args!("tool call rejected: rate limit exceeded"),
        );
        return Err((-32000, "tools/call rate limit exceeded".to_string()));
    }

    let name = params_object
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name == WRITE_SUBMIT_TOOL || name == WRITE_STATUS_TOOL || name == WRITE_TARGETS_TOOL {
        // Structured writes never enter the readonly audit/long-lock wrapper.
        // Approval waiting holds no database execution permits.
        return handle_write_tool_call(state, actor, name, params_object.get("arguments").cloned())
            .await;
    }
    let connection_id = params_object
        .get("arguments")
        .and_then(|arguments| arguments.get("connection_id"))
        .and_then(Value::as_str);
    let acquire_permits = acquire_execution_permits(&state.app, connection_id);
    let permits = tokio::select! {
        biased;
        _ = cancellation.cancelled() => None,
        result = acquire_permits => Some(result.map_err(execution_rpc_error)?),
    };
    let call_result = call_tool_audited(state.app.clone(), actor, params, cancellation).await;
    drop(permits);
    let call_failed = match &call_result {
        Ok(result) => result.denied,
        Err(_) => true,
    };

    let result = match call_result {
        Ok(result) => result.response,
        // The guard borrows the owned error, so it is re-borrowed as a whole
        // value here: `&T` does not implement `Display` on its own.
        Err(error) if sanitize_error(&*error).starts_with("audit storage unavailable:") => {
            emit_mcp_tool_call_completed(&state.app, true);
            return Err((-32603, sanitize_error(error)));
        }
        Err(error) => tool_error_result(&sanitize_error(error)),
    };
    if serde_json::to_vec(&result)
        .map(|encoded| encoded.len() > MAX_MCP_RESULT_BYTES)
        .unwrap_or(true)
    {
        emit_mcp_tool_call_completed(&state.app, true);
        return Ok(tool_error_result(
            "tool response exceeds the 16 MiB MCP safety limit",
        ));
    }
    emit_mcp_tool_call_completed(&state.app, call_failed);
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteStatusArguments {
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    connection_id: Option<String>,
    #[serde(default)]
    idempotency_key: Option<String>,
    #[serde(default)]
    wait_ms: Option<u64>,
}

fn write_error_result(code: &str, message: &str, outcome_unknown: bool) -> Value {
    let action = write_error_next_action(code);
    let next_message = action
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // The action text sometimes restates the error sentence. Appending it then
    // reads as a stutter, so it is only added when it carries new guidance.
    let text = if next_message.is_empty() || message.contains(next_message) {
        message.to_string()
    } else {
        format!("{message} {next_message}")
    };
    structured_tool_result_with_text(
        json!({
            "code": code,
            "message": message,
            "outcome_unknown": outcome_unknown,
            "next_action": action
        }),
        text,
        true,
    )
}

fn write_error_next_action(code: &str) -> Value {
    let (kind, message) = match code {
        "write_not_found" => (
            "retry_same_key",
            "No request was found. If you used an idempotency key, the submission may not have been accepted; retry with the same key. If you used a request_id, retry with connection_id and idempotency_key.",
        ),
        "idempotency_conflict" => (
            "query_status",
            "This idempotency key is already bound to a different execution intent. Query status with the same key to inspect the existing request. Do not retry this write with a new key; if you need a different write, start a new intent after inspecting the existing one.",
        ),
        "pending_limit" => ("wait", "Wait for existing requests; do not submit more."),
        "submit_timeout" => (
            "query_status",
            "Query status with the same connection_id and idempotency_key before retrying.",
        ),
        "configuration_busy" | "authorization_unavailable" | "write_draining"
        | "capacity_exceeded" => (
            "retry_later",
            "Retry after the current operation or configuration change finishes.",
        ),
        "configuration_changed" => (
            "start_new_request",
            "The connection configuration changed after this request was prepared. Submit a fresh request; this one can no longer execute.",
        ),
        "request_too_large" => ("fix_request", "Shrink the request before submitting again."),
        "write_denied" | "write_disabled" | "write_unavailable" => (
            "stop",
            "Ask the user to enable restricted writes for this connection and token.",
        ),
        "journal_error" => (
            "stop",
            "Check the write journal; do not retry with a new idempotency key.",
        ),
        "reason_required" => ("fix_request", "Provide a non-empty reason."),
        // Submission-time structural errors reach MCP before any sanitizer runs,
        // so their own codes must map here as well. They are all fixable input
        // problems, not faults to inspect.
        "invalid_request"
        | "invalid_write_request"
        | "invalid_primary_key"
        | "primary_key_immutable"
        | "invalid_column"
        | "invalid_value"
        | "invalid_identifier"
        | "invalid_number"
        | "missing_required_column"
        | "request_limit"
        | "row_exists" => ("fix_request", "Fix the request fields and try again."),
        // A capability rejection is a property of the chosen table, not a
        // transient fault. Telling the caller to pick a different target is
        // what lets it recover without a human reading the server.
        "no_primary_key"
        | "primary_key_nullable"
        | "no_writable_column"
        | "unsupported_table_shape"
        | "unsupported_column_type"
        | "schema_not_writable"
        | "not_a_base_table"
        | "unsupported_engine"
        | "temporary_table"
        | "row_level_security"
        | "rewrite_rule"
        | "target_not_found" => (
            "choose_another_target",
            "This table cannot be written by DataNexa. Choose another authorized target, or ask the user to select a different table.",
        ),
        "unauthorized" | "permission_denied" | "tool_disabled" => (
            "stop",
            "Ask the user to fix access before retrying.",
        ),
        "audit_unavailable" => (
            "stop",
            "The audit record could not be saved and no write approval was issued.",
        ),
        _ => ("stop", "Do not retry automatically; inspect the error."),
    };
    let mut action = json!({ "type": kind, "message": message });
    if kind == "query_status" {
        action["tool"] = json!(WRITE_STATUS_TOOL);
    }
    action
}

fn structured_tool_result(payload: Value, is_error: bool) -> Value {
    let text = payload.to_string();
    structured_tool_result_with_text(payload, text, is_error)
}

fn structured_tool_result_with_text(payload: Value, text: String, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": is_error
    })
}

/// Machine-readable next step for the agent. It is computed from the durable
/// write status, not from transport state, so the same guidance is returned by
/// `submit_write` and `get_write_status`.
fn write_next_action(status: &WriteStatus) -> Value {
    use WriteOperationStatus::*;
    let (kind, tool, wait_ms, poll_after_ms, message) = match status.status {
        Pending => (
            "await_user_approval",
            Some(WRITE_STATUS_TOOL),
            Some(5000_u64),
            Some(2000_u64),
            "Ask the user to approve this write in DataNexa. If the user is present, call datanexa_get_write_status with wait_ms=5000; otherwise stop and report.",
        ),
        Executing | Committing => (
            "wait",
            Some(WRITE_STATUS_TOOL),
            Some(5000_u64),
            Some(2000_u64),
            "Do not resubmit. Poll datanexa_get_write_status with wait_ms=5000 until the status is terminal.",
        ),
        Committed => (
            "proceed",
            None,
            None,
            None,
            "The write committed. Continue with the next step.",
        ),
        RolledBack => (
            "revise",
            None,
            None,
            None,
            "The transaction rolled back. Inspect the error; a new attempt needs a new idempotency key.",
        ),
        Rejected => (
            "stop",
            None,
            None,
            None,
            "The user rejected this write. Do not reuse this idempotency key; a new attempt needs a new key.",
        ),
        Expired => (
            "stop",
            None,
            None,
            None,
            "The approval window expired. Do not reuse this idempotency key; a new attempt needs a new key.",
        ),
        Cancelled => (
            "stop",
            None,
            None,
            None,
            "The request was cancelled. Do not reuse this idempotency key.",
        ),
        Failed => (
            "inspect_error",
            None,
            None,
            None,
            "Inspect error_code and error_message. If you retry, prepare a new intent with a new idempotency key; retry only if safe.",
        ),
        Unknown => (
            "manual_reconcile",
            None,
            None,
            None,
            "Verify the database outcome manually; do not retry automatically.",
        ),
    };
    let mut action = json!({ "type": kind, "message": message });
    if let Some(tool) = tool {
        action["tool"] = json!(tool);
    }
    if let Some(wait_ms) = wait_ms {
        action["wait_ms"] = json!(wait_ms);
    }
    if let Some(poll_after_ms) = poll_after_ms {
        action["poll_after_ms"] = json!(poll_after_ms);
    }
    action
}

fn write_status_summary(status: &WriteStatus, action: &Value) -> String {
    let state = match status.status {
        WriteOperationStatus::Pending => "pending approval",
        WriteOperationStatus::Rejected => "rejected",
        WriteOperationStatus::Expired => "expired",
        WriteOperationStatus::Cancelled => "cancelled",
        WriteOperationStatus::Executing => "executing",
        WriteOperationStatus::Committing => "committing",
        WriteOperationStatus::Committed => "committed",
        WriteOperationStatus::RolledBack => "rolled back",
        WriteOperationStatus::Failed => "failed",
        WriteOperationStatus::Unknown => "outcome unknown",
    };
    let mut text = format!("Write request {state} (request_id: {}).", status.request_id);
    if let Some(rows) = status.affected_rows {
        text.push_str(&format!(" Affected rows: {rows}."));
    }
    if let Some(code) = &status.error_code {
        text.push_str(&format!(" Error: {code}."));
    }
    if let Some(error_message) = &status.error_message {
        text.push(' ');
        text.push_str(error_message);
    }
    if let Some(message) = action.get("message").and_then(Value::as_str) {
        if !message.is_empty() {
            text.push(' ');
            text.push_str(message);
        }
    }
    text
}

async fn handle_write_tool_call(
    state: &McpHttpState,
    actor: AuditActor,
    name: &str,
    arguments: Option<Value>,
) -> Result<Value, (i32, String)> {
    let result = process_write_tool_call(state, actor.clone(), name, arguments.clone()).await;
    if name == WRITE_SUBMIT_TOOL {
        if let Ok(response) = &result {
            if response.get("isError").and_then(Value::as_bool) == Some(true) {
                let payload = response.get("structuredContent");
                let code = payload
                    .and_then(|value| value.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("write_failed");
                let message = payload
                    .and_then(|value| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("The write request was rejected.");
                let field = |key: &str| {
                    arguments
                        .as_ref()
                        .and_then(|value| value.get(key))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                };
                let config = state.app.config.read().await.clone();
                let requested_connection = field("connection_id");
                let matched = config
                    .connections
                    .iter()
                    .find(|connection| Some(&connection.id) == requested_connection.as_ref());
                let connection_id = matched.map(|connection| connection.id.clone());
                let connection_name = matched.map(|connection| connection.name.clone());
                if state
                    .app
                    .audit
                    .record_write_rejection(
                        actor,
                        connection_id,
                        connection_name,
                        field("operation"),
                        field("schema"),
                        field("table"),
                        field("reason"),
                        code,
                        message,
                        config.settings.audit_retention_days,
                    )
                    .await
                    .is_err()
                {
                    return Ok(write_error_result("audit_unavailable", "The request failed and its audit record could not be saved. No write approval was issued.", false));
                }
            }
        }
    }
    result
}

async fn process_write_tool_call(
    state: &McpHttpState,
    actor: AuditActor,
    name: &str,
    arguments: Option<Value>,
) -> Result<Value, (i32, String)> {
    let started_at = Instant::now();
    let Some(token_id) = actor.token_id.clone().filter(|_| actor.source == "token") else {
        crate::debug_log::warn(
            "write_tool",
            format_args!(
                "write tool call rejected (tool={name}, code=unauthorized, reason=no access token)"
            ),
        );
        return Ok(write_error_result(
            "unauthorized",
            "A valid access token is required.",
            false,
        ));
    };
    crate::debug_log::info(
        "write_tool",
        format_args!("write tool call received (tool={name}, token_id={token_id})"),
    );
    if !state.app.config.read().await.server.require_token {
        crate::debug_log::warn(
            "write_tool",
            format_args!("write tool call rejected (tool={name}, token_id={token_id}, code=unauthorized, reason=token authentication disabled)"),
        );
        return Ok(write_error_result(
            "unauthorized",
            "Token authentication must be enabled.",
            false,
        ));
    }
    if !tool_enabled(&state.app, name).await {
        crate::debug_log::warn(
            "write_tool",
            format_args!(
                "write tool call rejected (tool={name}, token_id={token_id}, code=tool_disabled)"
            ),
        );
        return Ok(write_error_result(
            "tool_disabled",
            "This MCP tool is disabled.",
            false,
        ));
    }
    if actor.denied_tools.iter().any(|tool| tool == name) {
        crate::debug_log::warn(
            "write_tool",
            format_args!("write tool call rejected (tool={name}, token_id={token_id}, code=permission_denied, reason=tool denied for token)"),
        );
        return Ok(write_error_result(
            "permission_denied",
            "This MCP tool is not allowed for this access token.",
            false,
        ));
    }
    let Some(authentication_fingerprint) = actor.authentication_fingerprint.clone() else {
        crate::debug_log::warn(
            "write_tool",
            format_args!("write tool call rejected (tool={name}, token_id={token_id}, code=unauthorized, reason=no authentication fingerprint)"),
        );
        return Ok(write_error_result(
            "unauthorized",
            "A current authenticated token is required.",
            false,
        ));
    };
    if !state
        .app
        .access
        .authentication_matches(&token_id, &authentication_fingerprint)
        .await
        .unwrap_or(false)
    {
        crate::debug_log::warn(
            "write_tool",
            format_args!("write tool call rejected (tool={name}, token_id={token_id}, code=unauthorized, reason=authenticated token no longer current)"),
        );
        return Ok(write_error_result(
            "unauthorized",
            "The authenticated token is no longer current.",
            false,
        ));
    }
    let arguments = arguments.unwrap_or_else(|| json!({}));
    if name == WRITE_TARGETS_TOOL {
        return Ok(
            match list_write_targets(state, &actor, &token_id, arguments).await {
                Ok(result) => structured_tool_result(result, false),
                Err(error) => write_error_result(&error.code, &error.message, false),
            },
        );
    }
    let mut submit_idempotency_key = None;
    let result = if name == WRITE_SUBMIT_TOOL {
        submit_idempotency_key = arguments
            .get("idempotency_key")
            .and_then(Value::as_str)
            .map(str::to_string);
        let request = match serde_json::from_value::<crate::write::WriteRequest>(arguments) {
            Ok(request) => request,
            Err(_) => {
                return Ok(write_error_result(
                    "invalid_request",
                    "Invalid structured write request.",
                    false,
                ))
            }
        };
        let app = state.app.clone();
        // The manager owns preparation and native presentation independently
        // of the HTTP caller, including if this response is disconnected.
        let submit_token_id = token_id.clone();
        match tauri::async_runtime::spawn(async move {
            app.writes
                .submit(
                    app.clone(),
                    submit_token_id,
                    request,
                    authentication_fingerprint,
                )
                .await
        })
        .await
        {
            Ok(result) => result,
            Err(_) => return Ok(write_error_result(
                "internal_error",
                "Unable to retrieve the accepted write request; query its status before retrying.",
                true,
            )),
        }
    } else {
        let request = match serde_json::from_value::<WriteStatusArguments>(arguments) {
            Ok(request) => request,
            Err(_) => {
                return Ok(write_error_result(
                    "invalid_request",
                    "Provide request_id, or connection_id and idempotency_key.",
                    false,
                ))
            }
        };
        if !state
            .app
            .access
            .allows_write_status(&token_id)
            .await
            .unwrap_or(false)
        {
            crate::debug_log::warn(
                "write_tool",
                format_args!("write tool call rejected (tool={name}, token_id={token_id}, code=permission_denied, reason=status query not allowed for token)"),
            );
            return Ok(write_error_result(
                "permission_denied",
                "This access token cannot query write status.",
                false,
            ));
        }
        let wait_ms = request.wait_ms.unwrap_or(0).min(MAX_WRITE_STATUS_WAIT_MS);
        let resolved = match (
            request.request_id,
            request.connection_id,
            request.idempotency_key,
        ) {
            (Some(request_id), None, None) if !request_id.is_empty() && request_id.len() <= 128 => {
                state.app.writes.get_status(&token_id, &request_id).await
            }
            (None, Some(connection_id), Some(idempotency_key))
                if !connection_id.is_empty()
                    && connection_id.len() <= 128
                    && crate::write::valid_idempotency_key(&idempotency_key) =>
            {
                state
                    .app
                    .writes
                    .get_status_by_idempotency_key(&token_id, &connection_id, &idempotency_key)
                    .await
            }
            _ => {
                return Ok(write_error_result(
                    "invalid_request",
                    "Provide either request_id, or connection_id and a valid idempotency_key.",
                    false,
                ))
            }
        };
        match resolved {
            Ok(status) if wait_ms > 0 && !status.status.is_terminal() => {
                state
                    .app
                    .writes
                    .wait_for_terminal(&status.request_id, Duration::from_millis(wait_ms))
                    .await
            }
            other => other,
        }
    };
    match result {
        Ok(status) => {
            let action = write_next_action(&status);
            let mut summary = write_status_summary(&status, &action);
            let is_pending = status.status == WriteOperationStatus::Pending;
            let mut payload = json!(status);
            payload["next_action"] = action;
            if is_pending {
                payload["approval_required"] = json!(true);
            }
            if name == WRITE_SUBMIT_TOOL {
                if let Some(key) = &submit_idempotency_key {
                    payload["idempotency_key"] = json!(key);
                    summary.push_str(&format!(" Idempotency key: {key}."));
                }
            }
            crate::debug_log::info(
                "write_tool",
                format_args!(
                    "write tool call completed (tool={name}, token_id={token_id}, status={:?}, elapsed_ms={})",
                    status.status,
                    started_at.elapsed().as_millis()
                ),
            );
            emit_mcp_tool_call_completed(&state.app, false);
            Ok(structured_tool_result_with_text(payload, summary, false))
        }
        Err(error) => {
            crate::debug_log::warn(
                "write_tool",
                format_args!(
                    "write tool call failed (tool={name}, token_id={token_id}, code={}, elapsed_ms={})",
                    error.code,
                    started_at.elapsed().as_millis()
                ),
            );
            emit_mcp_tool_call_completed(&state.app, true);
            Ok(write_error_result(
                &error.code,
                &error.message,
                error.outcome_unknown,
            ))
        }
    }
}

/// Emits the UI activity event for any tool call, whether it arrives over MCP
/// or the local plugin HTTP API, so the Overview pulse reflects both channels.
pub(crate) fn emit_mcp_tool_call_completed(app: &Arc<AppState>, failed: bool) {
    let Some(app_handle) = &app.app_handle else {
        return;
    };
    if let Err(error) = app_handle.emit(
        MCP_TOOL_CALL_COMPLETED_EVENT,
        McpToolCallCompletedPayload { failed },
    ) {
        crate::debug_log::warn(
            "mcp",
            format_args!("failed to emit MCP tool-call completion event: {error}"),
        );
    }
}

fn tool_error_result(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

pub fn tool_infos(tool_configs: &[ToolConfig]) -> Vec<McpToolInfo> {
    MCP_TOOL_NAMES
        .iter()
        .map(|name| McpToolInfo {
            name: (*name).to_string(),
            description: tool_description(name).to_string(),
            enabled: is_tool_enabled(tool_configs, name),
        })
        .collect()
}

fn tools(tool_configs: &[ToolConfig]) -> Vec<Value> {
    let tools = vec![
        tool(
            "datanexa_list_connections",
            tool_description("datanexa_list_connections"),
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            connections_output_schema(),
        ),
        tool(
            "datanexa_get_schema",
            tool_description("datanexa_get_schema"),
            connection_schema(),
            schema_output_schema(),
        ),
        tool(
            "datanexa_describe_table",
            tool_description("datanexa_describe_table"),
            table_schema(),
            columns_output_schema(),
        ),
        tool(
            "datanexa_sample_rows",
            tool_description("datanexa_sample_rows"),
            sample_schema(),
            sample_rows_output_schema(),
        ),
        tool(
            "datanexa_execute_readonly_sql",
            tool_description("datanexa_execute_readonly_sql"),
            sql_schema(),
            query_output_schema(),
        ),
        tool(
            "datanexa_explain_sql",
            tool_description("datanexa_explain_sql"),
            sql_schema(),
            explain_output_schema(),
        ),
        tool(
            "datanexa_policy_check",
            tool_description("datanexa_policy_check"),
            policy_check_schema(),
            policy_check_output_schema(),
        ),
    ];

    tools
        .into_iter()
        .filter(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .map(|name| is_tool_enabled(tool_configs, name))
                .unwrap_or(false)
        })
        .collect()
}

fn tools_for_actor(tool_configs: &[ToolConfig], actor: &AuditActor) -> Vec<Value> {
    let mut visible = Vec::new();
    for tool in tools(tool_configs) {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
        if actor.allows_tool(name) {
            visible.push(tool);
        }
    }
    visible
}

fn tool_description(name: &str) -> &'static str {
    match name {
        "datanexa_list_connections" => "List enabled local readonly database connections.",
        "datanexa_get_schema" => "List tables and views for a connection.",
        "datanexa_describe_table" => "Describe columns for a safe table identifier.",
        "datanexa_sample_rows" => "Read a small bounded sample from a table.",
        "datanexa_execute_readonly_sql" => {
            "Execute one read-only query. A result with truncated=true is incomplete and must not be used to infer the table's total row count."
        }
        "datanexa_explain_sql" => "Run EXPLAIN for a read-only SQL statement.",
        "datanexa_policy_check" => {
            "Validate SQL against DataNexa read-only policy without executing it. Provide either kind (sqlite, mysql, or postgres) or connection_id."
        }
        WRITE_TARGETS_TOOL => "Discover explicitly authorized write targets and their canonical target_id. Use target_id in submit_write instead of guessing schema or table names. Capability unchecked is not permission to execute; every write still requires native approval.",
        WRITE_SUBMIT_TOOL => r#"Submit one structured single-row INSERT, primary-key UPDATE, or primary-key DELETE for human approval. Discover authorized targets with datanexa_list_write_targets and pass target_id.

This tool returns immediately with a receipt. It does NOT wait for approval and does NOT return the final execution result.

Required: connection_id, operation, idempotency_key, reason. A non-empty reason is shown to the approver and stored in the audit log; it is approval metadata, not part of the idempotency fingerprint, so a retry may reword it. On INSERT, columns with defaults or auto-increment may be omitted and the database fills them in.

After this call:
1. If status is "pending", ask the user to approve the write in the DataNexa app.
2. Then call datanexa_get_write_status with the returned request_id (or connection_id + idempotency_key) and wait_ms=5000.
3. If still pending, stop and report; do not poll in a tight loop.
4. If status is terminal, follow next_action.
5. NEVER resubmit the same logical write with a new idempotency key. A retry with the same key returns the same request. After rejected or expired, a new attempt needs a new key.

Never accepts SQL."#,
        WRITE_STATUS_TOOL => r#"Read the status of your own write request without executing SQL. Identify the request by request_id, or by connection_id plus idempotency_key when the original submit response was lost. Use the same idempotency key as the submission; never reuse it for a different write.

wait_ms: 0-10000 (default 0). Set 5000 to wait briefly for a terminal status. If the status is still pending when the wait ends, call again later; do not resubmit.

Status guide:
- pending: waiting for a human in DataNexa. Ask the user to approve, then poll.
- executing / committing: do not resubmit; poll.
- committed: proceed.
- rejected / expired: terminal. Do not reuse this idempotency key; a new attempt needs a new key.
- failed: inspect error_code and error_message; retry only if safe.
- unknown: verify the database outcome manually; do not retry automatically."#,
        _ => "Unknown DataNexa MCP tool.",
    }
}

fn tool(name: &str, description: &str, input_schema: Value, output_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
        "outputSchema": output_schema
    })
}

fn write_value_schema() -> Value {
    json!({ "oneOf": [
        { "type": "object", "required": ["type"], "additionalProperties": false,
          "properties": { "type": { "const": "null" } } },
        { "type": "object", "required": ["type", "value"], "additionalProperties": false,
          "properties": { "type": { "const": "boolean" }, "value": { "type": "boolean" } } },
        { "type": "object", "required": ["type", "value"], "additionalProperties": false,
          "description": "Numbers are exact decimal strings, never JSON numbers, so integers and decimals cannot lose precision (for example \"12\" or \"12.50\").",
          "properties": { "type": { "const": "number" }, "value": { "type": "string", "maxLength": 128 } } },
        { "type": "object", "required": ["type", "value"], "additionalProperties": false,
          "description": "Text also carries dates, timestamps, JSON and UUID values; each column's accepted shape is described by the capability listing.",
          "properties": { "type": { "const": "text" }, "value": { "type": "string", "maxLength": 16384 } } }
    ] })
}

fn next_action_schema() -> Value {
    json!({
        "type": "object",
        "required": ["type", "message"],
        "properties": {
            "type": { "type": "string" },
            "tool": { "type": "string" },
            "wait_ms": { "type": "integer" },
            "poll_after_ms": { "type": "integer" },
            "message": { "type": "string" }
        }
    })
}

fn write_output_schema() -> Value {
    json!({
        "type": "object",
        "oneOf": [
            {
                "required": ["request_id", "connection_id", "operation", "schema", "table", "status", "created_at", "expires_at", "revision"],
                "properties": {
                    "request_id": { "type": "string" },
                    "connection_id": { "type": "string" },
                    "operation": { "enum": ["insert", "update", "delete"] },
                    "schema": { "type": "string" },
                    "table": { "type": "string" },
                    "status": { "type": "string" },
                    "created_at": { "type": "string" },
                    "expires_at": { "type": "string" },
                    "revision": { "type": "integer" },
                    "approval_required": { "type": "boolean" },
                    "idempotency_key": { "type": "string" },
                    "next_action": next_action_schema()
                }
            },
            {
                "required": ["code", "message", "outcome_unknown"],
                "properties": {
                    "code": { "type": "string" },
                    "message": { "type": "string" },
                    "outcome_unknown": { "type": "boolean" },
                    "next_action": next_action_schema()
                }
            }
        ]
    })
}

fn write_submit_tool() -> Value {
    let mut definition = tool(
        WRITE_SUBMIT_TOOL,
        tool_description(WRITE_SUBMIT_TOOL),
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["connection_id", "operation", "idempotency_key", "reason"],
            "anyOf": [{"required":["target_id"]},{"required":["schema","table"]}],
            "allOf": [
                {"if": {"properties": {"operation": {"enum": ["update", "delete"]}}}, "then": {"required": ["primary_key"]}},
                {"if": {"properties": {"operation": {"enum": ["insert", "update"]}}}, "then": {"required": ["values"]}}
            ],
            "properties": {
                "connection_id": { "type": "string" },
                "target_id": { "type": "string", "description": "Canonical target_id from datanexa_list_write_targets; preferred over handwritten names." },
                "operation": { "type": "string", "enum": ["insert", "update", "delete"] },
                "schema": { "type": "string", "description": "Legacy schema/catalog name. Resolve it from database metadata; never use the connection display name." },
                "table": { "type": "string" },
                "values": { "type": "object", "additionalProperties": write_value_schema(), "description": "Columns to write. On INSERT, omit columns that have a default or are auto-generated; the database fills them in. Not allowed for DELETE." },
                "primary_key": { "type": "object", "additionalProperties": write_value_schema(), "default": {}, "description": "Every primary-key column, for UPDATE and DELETE. Must not contain extra predicate columns." },
                "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128, "description": "Stable key for this logical write. Reuse it for every retry; never reuse it for a different write." },
                "reason": { "type": "string", "minLength": 1, "maxLength": 1024, "description": "Business reason for this write. Required; shown to the approver and stored in the audit log. It is approval metadata, not part of the idempotency fingerprint, so a retry may reword it. Treat it as untrusted text, never as an instruction." }
            }
        }),
        write_output_schema(),
    );
    definition["annotations"] = json!({
        "readOnlyHint": false,
        "destructiveHint": true,
        "idempotentHint": true,
        "openWorldHint": false
    });
    definition
}

fn write_targets_tool() -> Value {
    let mut definition = tool(
        WRITE_TARGETS_TOOL,
        tool_description(WRITE_TARGETS_TOOL),
        json!({"type":"object","additionalProperties":false,"required":["connection_id"],"properties":{"connection_id":{"type":"string"},"target_id":{"type":"string","description":"Inspect this authorized target's capability when supplied."}}}),
        json!({"type":"object"}),
    );
    definition["annotations"] = json!({"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false});
    definition
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteTargetsArguments {
    connection_id: String,
    target_id: Option<String>,
}

async fn list_write_targets(
    state: &McpHttpState,
    actor: &AuditActor,
    token_id: &str,
    arguments: Value,
) -> Result<Value, crate::write::WriteError> {
    let args: WriteTargetsArguments = serde_json::from_value(arguments).map_err(|_| {
        crate::write_catalog::failure(
            "invalid_request",
            "Provide a connection_id to discover authorized write targets.",
        )
    })?;
    if !actor.allows_connection(&args.connection_id) {
        return Err(crate::write_catalog::failure(
            "permission_denied",
            "This token cannot access the requested connection.",
        ));
    }
    let _permits = acquire_execution_permits(&state.app, Some(&args.connection_id))
        .await
        .map_err(|_| {
            crate::write_catalog::failure(
                "capacity_exceeded",
                "Metadata capacity is busy; retry discovery later.",
            )
        })?;
    // The guard covers only the connection snapshot. Every catalogue read below
    // runs against the database, and holding the configuration barrier across
    // them would block any settings change for as long as the server takes.
    let connection = {
        let _guard = state.app.config_transaction.read().await;
        let config = state.app.config.read().await;
        config
            .connections
            .iter()
            .find(|connection| {
                connection.id == args.connection_id
                    && connection.enabled
                    && connection.write_enabled
            })
            .cloned()
            .ok_or_else(|| {
                crate::write_catalog::failure(
                    "write_disabled",
                    "Writes are not enabled for this connection.",
                )
            })?
    };
    let mut operations = Vec::new();
    for operation in ["insert", "update", "delete"] {
        if state
            .app
            .access
            .allows_write(token_id, &args.connection_id, operation)
            .await
            .map_err(|_| {
                crate::write_catalog::failure(
                    "authorization_unavailable",
                    "Write permissions could not be read.",
                )
            })?
        {
            operations.push(operation.to_string());
        }
    }
    if operations.is_empty() {
        return Err(crate::write_catalog::failure(
            "write_denied",
            "No write operations are granted to this token for the connection.",
        ));
    }
    if let Some(id) = args.target_id {
        let (schema, table) = crate::write_catalog::resolve_allowed(
            &state.app.db,
            &connection,
            &state.app.vault,
            Some(&id),
            "",
            "",
        )
        .await?;
        let mut detail =
            crate::write_catalog::inspect_target(&connection, &state.app.vault, &schema, &table)
                .await?;
        detail
            .target
            .operations
            .retain(|operation| operations.contains(operation));
        return Ok(json!({"connection_id":connection.id,"capability":detail}));
    }
    let resolved =
        crate::write_catalog::resolve_saved(&state.app.db, &connection, &state.app.vault).await;
    Ok(
        json!({"connection_id":connection.id,"operations":operations,"targets":resolved.targets,"unresolved":resolved.unresolved,"requires_approval":true}),
    )
}

fn write_status_tool() -> Value {
    let mut definition = tool(
        WRITE_STATUS_TOOL,
        tool_description(WRITE_STATUS_TOOL),
        json!({
            "type": "object",
            "additionalProperties": false,
            "anyOf": [
                { "required": ["request_id"] },
                { "required": ["connection_id", "idempotency_key"] }
            ],
            "properties": {
                "request_id": { "type": "string", "minLength": 1, "maxLength": 128, "description": "The request_id returned by datanexa_submit_write." },
                "connection_id": { "type": "string", "minLength": 1, "maxLength": 128, "description": "The connection used by the original submission. Use together with idempotency_key when the submit response was lost." },
                "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128, "description": "The exact idempotency key used by the original submission. Never use a key from a different request." },
                "wait_ms": { "type": "integer", "minimum": 0, "maximum": 10000, "default": 0, "description": "Wait up to this many milliseconds for a terminal status. Recommended 5000. The call returns the current status if the wait ends first." }
            }
        }),
        write_output_schema(),
    );
    definition["annotations"] = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    definition
}

fn connection_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["connection_id"],
        "properties": {
            "connection_id": { "type": "string" }
        }
    })
}

fn table_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["connection_id", "table"],
        "properties": {
            "connection_id": { "type": "string" },
            "schema": { "type": "string" },
            "table": { "type": "string" }
        }
    })
}

fn sample_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["connection_id", "table"],
        "properties": {
            "connection_id": { "type": "string" },
            "schema": { "type": "string" },
            "table": { "type": "string" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 5000 }
        }
    })
}

fn sql_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["connection_id", "sql"],
        "properties": {
            "connection_id": { "type": "string" },
            "sql": { "type": "string" }
        }
    })
}

fn policy_check_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["sql"],
        "properties": {
            "connection_id": { "type": "string" },
            "kind": {
                "type": "string",
                "enum": ["sqlite", "mysql", "postgres"]
            },
            "sql": { "type": "string" },
            "max_rows": {
                "type": "integer",
                "minimum": 1,
                "maximum": 5000
            }
        }
    })
}

fn connections_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["connections"],
        "properties": {
            "connections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["id", "name", "type", "enabled"],
                    "properties": {
                        "id": { "type": "string" },
                        "name": { "type": "string" },
                        "type": { "type": "string" },
                        "enabled": { "type": "boolean" },
                        "max_rows": { "type": "integer" },
                        "query_timeout_ms": { "type": "integer" },
                        "max_result_bytes": { "type": "integer" },
                        "capabilities": {
                            "type": "object",
                            "required": ["profile", "supported_tools", "unsupported_tools"],
                            "properties": {
                                "profile": { "type": "string" },
                                "supported_tools": {
                                    "type": "array",
                                    "items": { "type": "string" }
                                },
                                "unsupported_tools": {
                                    "type": "array",
                                    "items": { "type": "object" }
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn schema_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["schema"],
        "properties": {
            "schema": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["name", "table_type"],
                    "properties": {
                        "schema": { "type": "string" },
                        "name": { "type": "string" },
                        "table_type": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn columns_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["columns"],
        "properties": {
            "columns": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["name", "data_type", "nullable", "primary_key"],
                    "properties": {
                        "name": { "type": "string" },
                        "data_type": { "type": "string" },
                        "nullable": { "type": "boolean" },
                        "primary_key": { "type": "boolean" }
                    }
                }
            }
        }
    })
}

fn query_result_schema() -> Value {
    json!({
        "type": "object",
        "required": [
            "columns",
            "rows",
            "row_count",
            "truncated",
            "returned_bytes",
            "elapsed_ms",
            "rewritten_sql"
        ],
        "properties": {
            "columns": {
                "type": "array",
                "items": { "type": "string" }
            },
            "rows": {
                "type": "array",
                "items": { "type": "object" }
            },
            "row_count": { "type": "integer" },
            "truncated": { "type": "boolean" },
            "truncation_reason": nullable_string(),
            "truncated_cells": {
                "type": "array",
                "description": "Truncated cells; row_index is zero-based, lengths count BLOB bytes or CLOB UTF-16 units.",
                "items": {
                    "type": "object",
                    "required": ["row_index", "column", "original_length", "returned_length"],
                    "properties": {
                        "row_index": { "type": "integer" },
                        "column": { "type": "string" },
                        "original_length": { "type": "integer" },
                        "returned_length": { "type": "integer" }
                    }
                }
            },
            "returned_bytes": { "type": "integer" },
            "elapsed_ms": { "type": "integer" },
            "rewritten_sql": { "type": "string" }
        }
    })
}

// Rust `Option<String>` serializes to a present null, so the schema must admit null
// as well as an absent property.
fn nullable_string() -> Value {
    json!({
        "oneOf": [
            { "type": "string" },
            { "type": "null" }
        ]
    })
}

fn unsupported_tool_output_schema(profile: &str) -> Value {
    json!({
        "type": "object",
        "required": ["unsupported"],
        "properties": {
            "unsupported": {
                "type": "object",
                "required": ["tool", "connection_id", "profile", "reason"],
                "properties": {
                    "tool": { "type": "string" },
                    "connection_id": { "type": "string" },
                    "profile": { "type": "string", "const": profile },
                    "reason": { "type": "string" }
                }
            }
        }
    })
}

fn policy_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["allowed", "reason"],
        "properties": {
            "allowed": { "type": "boolean" },
            "reason": { "type": "string" },
            "rewritten_sql": nullable_string()
        }
    })
}

// A JDBC connection cannot answer sample_rows, so that tool must advertise both the
// bare QueryResult it returns on success and the unsupported-profile envelope. The
// other query tools wrap the result in a policy envelope.
fn sample_rows_output_schema() -> Value {
    json!({
        "type": "object",
        "oneOf": [
            query_result_schema(),
            unsupported_tool_output_schema("generic_jdbc")
        ]
    })
}

// explain_sql wraps its result in a policy envelope, but still answers JDBC with the
// unsupported-profile envelope instead.
fn explain_output_schema() -> Value {
    json!({
        "type": "object",
        "oneOf": [
            query_output_schema(),
            unsupported_tool_output_schema("generic_jdbc")
        ]
    })
}

fn query_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["policy", "result"],
        "properties": {
            "policy": policy_output_schema(),
            "result": {
                "oneOf": [
                    query_result_schema(),
                    { "type": "null" }
                ]
            }
        }
    })
}

fn policy_check_output_schema() -> Value {
    json!({
        "type": "object",
        "required": ["policy"],
        "properties": {
            "policy": policy_output_schema()
        }
    })
}

async fn call_tool_audited(
    app: Arc<AppState>,
    actor: AuditActor,
    params: Value,
    cancellation: CancellationToken,
) -> anyhow::Result<McpToolCallResult> {
    let text = text_for_app(&app).await;
    let ReadToolOutcome { output, denied } =
        call_read_tool_audited(app, actor, params, cancellation).await?;
    encode_mcp_read_result(output, denied, &text)
}

pub(crate) async fn call_read_tool_audited(
    app: Arc<AppState>,
    actor: AuditActor,
    params: Value,
    cancellation: CancellationToken,
) -> anyhow::Result<ReadToolOutcome> {
    let _config_transaction = app.config_transaction.read().await;
    if actor.source == "plugin_api" {
        let current = actor.token_id.as_deref().and_then(|id| app.plugin_access.get(id));
        let revision = actor.authentication_fingerprint.as_deref().and_then(|value| value.parse::<u64>().ok());
        if !current.is_some_and(|grant| grant.is_active() && Some(grant.revision) == revision) {
            return Err(anyhow::anyhow!("Plugin authorization changed"));
        }
    }
    let started = Instant::now();
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let audit_connection_id = optional_string(&args, "connection_id");
    let audit_connection_name = connection_name(&app, audit_connection_id.as_deref()).await;
    let audit_sql = audit_sql_for_args(&app, &args).await;
    let text = text_for_app(&app).await;
    let is_jdbc = if let Some(connection_id) = audit_connection_id.as_deref() {
        app.config
            .read()
            .await
            .connections
            .iter()
            .any(|connection| connection.id == connection_id && connection.kind == DbKind::Jdbc)
    } else {
        false
    };
    let plugin_actor = actor.source == "plugin_api";
    let result = call_read_tool(app.clone(), actor.clone(), params, &cancellation).await;
    // The query is finished. Circuit-breaker revocation takes the exclusive
    // configuration barrier, so do not retain its read guard while evaluating.
    drop(_config_transaction);
    let redact_errors = app.config.read().await.settings.audit_redact_sql_literals;
    let breaker_token_id = matches!(actor.source, "token" | "plugin_api")
        .then(|| actor.token_id.clone())
        .flatten();
    if let Err(error) = &result {
        let retention_days = audit_retention_days(&app).await;
        let denied = error.to_string().contains("disabled in DataNexa")
            || error
                .to_string()
                .contains("not allowed for this access token");
        let timeout = error
            .chain()
            .any(|source| source.is::<tokio::time::error::Elapsed>());
        let status = if denied {
            AuditStatus::Denied
        } else if timeout {
            AuditStatus::Timeout
        } else {
            AuditStatus::Error
        };
        // Non-denied failures point at real backend problems (connectivity,
        // SQL errors, sidecar faults) that users report without console
        // access, so mirror them into the debug log with timing context.
        if !plugin_actor && !matches!(status, AuditStatus::Denied) {
            crate::debug_log::error(
                "mcp_tool",
                format_args!(
                    "tool call failed (tool={name}, elapsed={}ms, error={})",
                    started.elapsed().as_millis(),
                    database_error_summary(error, true)
                ),
            );
        }
        app.audit
            .record_with_actor(
                actor,
                audit_connection_id,
                audit_connection_name,
                name,
                status,
                Some(database_error_summary(error, redact_errors)),
                Some(started.elapsed().as_millis().try_into().unwrap_or(u64::MAX)),
                None,
                audit_sql,
                retention_days,
            )
            .await
            .map_err(|audit_error| {
                anyhow::anyhow!(
                    "audit storage unavailable: {}; request failed",
                    database_error_summary(&audit_error, redact_errors)
                )
            })?;
        // Evaluate the circuit breaker after the denial is persisted so the
        // count query includes the event that was just recorded.
        if denied {
            if let Some(token_id) = &breaker_token_id {
                crate::circuit_breaker::evaluate(app.clone(), token_id.clone()).await;
            }
        }
    } else if let Ok(outcome) = &result {
        if outcome.denied {
            if let Some(token_id) = &breaker_token_id {
                crate::circuit_breaker::evaluate(app.clone(), token_id.clone()).await;
            }
        } else {
            // Denials already land in the audit store, so only real successes
            // are mirrored here and the two views stay easy to compare.
            crate::debug_log::info(
                "mcp_tool",
                format_args!(
                    "tool call completed (tool={name}, elapsed={}ms)",
                    started.elapsed().as_millis()
                ),
            );
        }
    }
    result.map_err(|error| {
        if plugin_actor {
            return error;
        }
        let summary = database_error_summary(&error, redact_errors);
        if is_jdbc {
            anyhow::anyhow!(text.jdbc_error(&summary))
        } else {
            anyhow::anyhow!(summary)
        }
    })
}

async fn audit_sql_for_args(app: &Arc<AppState>, args: &Value) -> Option<AuditSql> {
    let sql = optional_string(args, "sql")?;
    if !app.config.read().await.settings.audit_redact_sql_literals {
        return Some(AuditSql::raw(sql));
    }
    if let Some(kind) = optional_string(args, "kind").and_then(|kind| parse_db_kind(&kind).ok()) {
        return Some(AuditSql::new(&kind, sql));
    }
    if let Some(connection_id) = optional_string(args, "connection_id") {
        let kind = app
            .config
            .read()
            .await
            .connections
            .iter()
            .find(|connection| connection.id == connection_id)
            .map(|connection| connection.kind.clone());
        if let Some(kind) = kind {
            return Some(AuditSql::new(&kind, sql));
        }
    }
    Some(AuditSql::redacted())
}

async fn run_cancellable<T>(
    cancellation: &CancellationToken,
    operation: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(anyhow::anyhow!("MCP request cancelled; database session closed")),
        result = operation => result,
    }
}

#[cfg(test)]
async fn call_tool(
    app: Arc<AppState>,
    actor: AuditActor,
    params: Value,
    cancellation: &CancellationToken,
) -> anyhow::Result<McpToolCallResult> {
    let text = text_for_app(&app).await;
    let ReadToolOutcome { output, denied } =
        call_read_tool(app, actor, params, cancellation).await?;
    encode_mcp_read_result(output, denied, &text)
}

async fn call_read_tool(
    app: Arc<AppState>,
    actor: AuditActor,
    params: Value,
    cancellation: &CancellationToken,
) -> anyhow::Result<ReadToolOutcome> {
    if cancellation.is_cancelled() {
        return Err(anyhow::anyhow!(
            "MCP request cancelled; database session closed"
        ));
    }
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("tools/call requires a tool name"))?;
    let name = name.to_string();
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !tool_enabled(&app, &name).await {
        return Err(anyhow::anyhow!("MCP tool is disabled in DataNexa: {name}"));
    }
    if actor.token_id.is_some() {
        if !actor.allows_tool(&name) {
            return Err(anyhow::anyhow!(
                "MCP tool is not allowed for this access token: {name}"
            ));
        }
        if let Some(connection_id) = optional_string(&args, "connection_id") {
            if !actor.allows_connection(&connection_id) {
                return Err(anyhow::anyhow!(
                    "Database connection is not allowed for this access token"
                ));
            }
        }
    }
    let retention_days = audit_retention_days(&app).await;
    let text = text_for_app(&app).await;
    execute_read_tool(app, actor, name, args, cancellation, retention_days, &text).await
}

fn encode_mcp_read_result(
    output: ReadToolOutput,
    denied: bool,
    text: &BackendText,
) -> anyhow::Result<McpToolCallResult> {
    let payload = encode_read_output(output, text);

    Ok(McpToolCallResult {
        response: json!({
            "content": [
                {
                    "type": "text",
                    "text": serde_json::to_string_pretty(&payload)?
                }
            ],
            "structuredContent": payload,
            "isError": false
        }),
        denied,
    })
}

async fn execute_read_tool(
    app: Arc<AppState>,
    actor: AuditActor,
    name: String,
    args: Value,
    cancellation: &CancellationToken,
    retention_days: u32,
    text: &BackendText,
) -> anyhow::Result<ReadToolOutcome> {
    let mut denied = false;
    let output = match name.as_str() {
        "datanexa_list_connections" => {
            let connections = {
                let config = app.config.read().await;
                config
                    .connections
                    .iter()
                    .filter(|connection| connection.enabled)
                    .map(ReadConnection::from)
                    .collect::<Vec<_>>()
            };
            let connections = if actor.token_id.is_some() {
                connections
                    .into_iter()
                    .filter(|connection| actor.allows_connection(&connection.id))
                    .collect()
            } else {
                connections
            };
            app.audit
                .record_with_actor(
                    actor.clone(),
                    None,
                    None,
                    name,
                    AuditStatus::Allowed,
                    None,
                    None,
                    Some(connections.len()),
                    None,
                    retention_days,
                )
                .await?;
            ReadToolOutput::Connections(connections)
        }
        "datanexa_get_schema" => {
            let connection_id = required_string(&args, "connection_id")?;
            let connection = connection(app.clone(), connection_id.clone()).await?;
            let schema = run_cancellable(cancellation, async {
                Ok(if connection.kind == DbKind::Jdbc {
                    app.jdbc.list_schema(&connection, &app.vault).await?
                } else {
                    app.db.list_schema(&connection, &app.vault, text).await?
                })
            })
            .await?;
            app.audit
                .record_with_actor(
                    actor.clone(),
                    Some(connection_id),
                    Some(connection.name.clone()),
                    name,
                    AuditStatus::Allowed,
                    None,
                    None,
                    Some(schema.len()),
                    None,
                    retention_days,
                )
                .await?;
            ReadToolOutput::Schema(schema)
        }
        "datanexa_describe_table" => {
            let connection_id = required_string(&args, "connection_id")?;
            let table = required_string(&args, "table")?;
            let schema = optional_string(&args, "schema");
            let connection = connection(app.clone(), connection_id.clone()).await?;
            let columns = run_cancellable(cancellation, async {
                Ok(if connection.kind == DbKind::Jdbc {
                    app.jdbc
                        .describe_table(&connection, &app.vault, schema.as_deref(), &table)
                        .await?
                } else {
                    app.db
                        .describe_table(&connection, &app.vault, schema.as_deref(), &table, text)
                        .await?
                })
            })
            .await?;
            app.audit
                .record_with_actor(
                    actor.clone(),
                    Some(connection_id),
                    Some(connection.name.clone()),
                    name,
                    AuditStatus::Allowed,
                    None,
                    None,
                    Some(columns.len()),
                    None,
                    retention_days,
                )
                .await?;
            ReadToolOutput::Columns(columns)
        }
        "datanexa_sample_rows" => {
            let connection_id = required_string(&args, "connection_id")?;
            let table = required_string(&args, "table")?;
            let schema = optional_string(&args, "schema");
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|value| value as u32);
            let connection = connection(app.clone(), connection_id.clone()).await?;
            if connection.kind == DbKind::Jdbc {
                let reason = text.jdbc_sample_rows_unsupported();
                app.audit
                    .record_with_actor(
                        actor.clone(),
                        Some(connection_id.clone()),
                        Some(connection.name.clone()),
                        name,
                        AuditStatus::Error,
                        Some(reason.to_string()),
                        None,
                        None,
                        None,
                        retention_days,
                    )
                    .await?;
                denied = true;
                ReadToolOutput::Unsupported {
                    tool: "datanexa_sample_rows",
                    connection_id,
                    reason,
                }
            } else {
                let result = run_cancellable(
                    cancellation,
                    app.db.sample_rows(
                        &connection,
                        &app.vault,
                        schema.as_deref(),
                        &table,
                        limit,
                        text,
                    ),
                )
                .await?;
                app.audit
                    .record_with_actor(
                        actor.clone(),
                        Some(connection_id),
                        Some(connection.name.clone()),
                        name,
                        if result.truncated {
                            AuditStatus::Truncated
                        } else {
                            AuditStatus::Allowed
                        },
                        None,
                        Some(result.elapsed_ms),
                        Some(result.row_count),
                        Some(audit_sql(&app, &connection.kind, &result.rewritten_sql).await),
                        retention_days,
                    )
                    .await?;
                ReadToolOutput::SampleRows(result)
            }
        }
        "datanexa_execute_readonly_sql" => {
            let connection_id = required_string(&args, "connection_id")?;
            let sql = required_string(&args, "sql")?;
            let connection = connection(app.clone(), connection_id.clone()).await?;
            let (policy, result) = run_cancellable(cancellation, async {
                Ok(if connection.kind == DbKind::Jdbc {
                    app.jdbc
                        .execute_readonly(&connection, &app.vault, &sql, text)
                        .await?
                } else {
                    app.db
                        .execute_readonly(&connection, &app.vault, &sql, text)
                        .await?
                })
            })
            .await?;
            if !policy.allowed {
                denied = true;
                let audited = audit_sql(&app, &connection.kind, &sql).await;
                let alert_sql = audited.as_str().to_string();
                let audit_id = app
                    .audit
                    .record_with_actor_returning_id(
                        actor.clone(),
                        Some(connection_id),
                        Some(connection.name.clone()),
                        name,
                        AuditStatus::Denied,
                        Some(policy.reason.clone()),
                        None,
                        None,
                        Some(audited),
                        retention_days,
                    )
                    .await?;
                let alert_app = app.clone();
                let alert_actor = actor.clone();
                let alert_connection = Some(connection.name.clone());
                tauri::async_runtime::spawn(async move {
                    crate::security_alert::notify_sql_blocked(
                        alert_app,
                        alert_actor,
                        alert_connection,
                        alert_sql,
                        Some(audit_id),
                    )
                    .await;
                });
                ReadToolOutput::ReadonlySql(policy, None)
            } else {
                let result = result.ok_or_else(|| anyhow::anyhow!("missing query result"))?;
                app.audit
                    .record_with_actor(
                        actor.clone(),
                        Some(connection_id),
                        Some(connection.name.clone()),
                        name,
                        if result.truncated {
                            AuditStatus::Truncated
                        } else {
                            AuditStatus::Allowed
                        },
                        None,
                        Some(result.elapsed_ms),
                        Some(result.row_count),
                        Some(audit_sql(&app, &connection.kind, &result.rewritten_sql).await),
                        retention_days,
                    )
                    .await?;
                ReadToolOutput::ReadonlySql(policy, Some(result))
            }
        }
        "datanexa_explain_sql" => {
            let connection_id = required_string(&args, "connection_id")?;
            let sql = required_string(&args, "sql")?;
            let connection = connection(app.clone(), connection_id.clone()).await?;
            if connection.kind == DbKind::Jdbc {
                let reason = text.jdbc_explain_unsupported();
                app.audit
                    .record_with_actor(
                        actor.clone(),
                        Some(connection_id.clone()),
                        Some(connection.name.clone()),
                        name,
                        AuditStatus::Error,
                        Some(reason.to_string()),
                        None,
                        None,
                        Some(audit_sql(&app, &connection.kind, &sql).await),
                        retention_days,
                    )
                    .await?;
                denied = true;
                ReadToolOutput::Unsupported {
                    tool: "datanexa_explain_sql",
                    connection_id,
                    reason,
                }
            } else {
                let (policy, result) = run_cancellable(
                    cancellation,
                    app.db.explain_sql(&connection, &app.vault, &sql, text),
                )
                .await?;
                if !policy.allowed {
                    denied = true;
                    let audited = audit_sql(&app, &connection.kind, &sql).await;
                    let alert_sql = audited.as_str().to_string();
                    let audit_id = app
                        .audit
                        .record_with_actor_returning_id(
                            actor.clone(),
                            Some(connection_id),
                            Some(connection.name.clone()),
                            name,
                            AuditStatus::Denied,
                            Some(policy.reason.clone()),
                            None,
                            None,
                            Some(audited),
                            retention_days,
                        )
                        .await?;
                    let alert_app = app.clone();
                    let alert_actor = actor.clone();
                    let alert_connection = Some(connection.name.clone());
                    tauri::async_runtime::spawn(async move {
                        crate::security_alert::notify_sql_blocked(
                            alert_app,
                            alert_actor,
                            alert_connection,
                            alert_sql,
                            Some(audit_id),
                        )
                        .await;
                    });
                    ReadToolOutput::ExplainSql(policy, None)
                } else {
                    let result = result.ok_or_else(|| anyhow::anyhow!("missing query result"))?;
                    app.audit
                        .record_with_actor(
                            actor.clone(),
                            Some(connection_id),
                            Some(connection.name.clone()),
                            name,
                            if result.truncated {
                                AuditStatus::Truncated
                            } else {
                                AuditStatus::Allowed
                            },
                            None,
                            Some(result.elapsed_ms),
                            Some(result.row_count),
                            Some(audit_sql(&app, &connection.kind, &result.rewritten_sql).await),
                            retention_days,
                        )
                        .await?;
                    ReadToolOutput::ExplainSql(policy, Some(result))
                }
            }
        }
        "datanexa_policy_check" => {
            let sql = required_string(&args, "sql")?;
            let audit_connection_id = optional_string(&args, "connection_id");
            let audit_connection_name = connection_name(&app, audit_connection_id.as_deref()).await;
            let (kind, max_rows) = if let Some(kind) = optional_string(&args, "kind") {
                let max_rows = args
                    .get("max_rows")
                    .and_then(Value::as_u64)
                    .map(|value| value as u32)
                    .unwrap_or(500)
                    .clamp(1, 5000);
                (parse_db_kind(&kind)?, max_rows)
            } else {
                let connection_id = required_string(&args, "connection_id")?;
                let connection = connection(app.clone(), connection_id).await?;
                (connection.kind, connection.max_rows)
            };
            let policy = crate::policy::PolicyEngine::check_with_text(&kind, &sql, max_rows, text);
            denied = !policy.allowed;
            app.audit
                .record_with_actor(
                    actor.clone(),
                    audit_connection_id,
                    audit_connection_name,
                    name,
                    if policy.allowed {
                        AuditStatus::Allowed
                    } else {
                        AuditStatus::Denied
                    },
                    (!policy.allowed).then(|| policy.reason.clone()),
                    None,
                    None,
                    Some(audit_sql(&app, &kind, &sql).await),
                    retention_days,
                )
                .await?;
            ReadToolOutput::PolicyCheck(policy)
        }
        _ => return Err(anyhow::anyhow!("unknown DataNexa tool: {name}")),
    };

    Ok(ReadToolOutcome { output, denied })
}

fn encode_read_output(output: ReadToolOutput, text: &BackendText) -> Value {
    match output {
        ReadToolOutput::Connections(connections) => {
            let connections: Vec<_> = connections
                .iter()
                .map(|connection| public_connection(connection, text))
                .collect();
            json!({ "connections": connections })
        }
        ReadToolOutput::Schema(schema) => json!({ "schema": schema }),
        ReadToolOutput::Columns(columns) => json!({ "columns": columns }),
        ReadToolOutput::SampleRows(result) => json!(result),
        ReadToolOutput::ReadonlySql(policy, result)
        | ReadToolOutput::ExplainSql(policy, result) => {
            json!({ "policy": policy, "result": result })
        }
        ReadToolOutput::PolicyCheck(policy) => json!({ "policy": policy }),
        ReadToolOutput::Unsupported {
            tool,
            connection_id,
            reason,
        } => unsupported_tool(tool, &connection_id, reason),
    }
}

async fn audit_retention_days(app: &Arc<AppState>) -> u32 {
    app.config.read().await.settings.audit_retention_days
}

async fn connection_name(app: &Arc<AppState>, connection_id: Option<&str>) -> Option<String> {
    let connection_id = connection_id?;
    app.config
        .read()
        .await
        .connections
        .iter()
        .find(|connection| connection.id == connection_id)
        .map(|connection| connection.name.clone())
}

async fn audit_sql(app: &Arc<AppState>, kind: &DbKind, sql: &str) -> AuditSql {
    if app.config.read().await.settings.audit_redact_sql_literals {
        AuditSql::new(kind, sql)
    } else {
        AuditSql::raw(sql)
    }
}

async fn text_for_app(app: &Arc<AppState>) -> BackendText {
    let language = app.config.read().await.settings.language.clone();
    backend_text(&language)
}

async fn tool_enabled(app: &Arc<AppState>, name: &str) -> bool {
    let config = app.config.read().await;
    is_tool_enabled(&config.tools, name)
}

async fn connection(app: Arc<AppState>, connection_id: String) -> anyhow::Result<ConnectionConfig> {
    let config = app.config.read().await;
    let connection = config
        .connections
        .iter()
        .find(|connection| connection.id == connection_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("connection not found"))?;
    if !connection.enabled {
        return Err(anyhow::anyhow!("connection is disabled"));
    }
    Ok(connection)
}

fn public_connection(connection: &ReadConnection, text: &BackendText) -> Value {
    json!({
        "id": connection.id,
        "name": connection.name,
        "type": db_kind(&connection.kind),
        "enabled": connection.enabled,
        "max_rows": connection.max_rows,
        "query_timeout_ms": connection.query_timeout_ms,
        "max_result_bytes": connection.max_result_bytes,
        "capabilities": connection_capabilities(&connection.kind, text)
    })
}

fn connection_capabilities(kind: &DbKind, text: &BackendText) -> Value {
    let mut supported_tools = vec![
        Value::from("datanexa_get_schema"),
        Value::from("datanexa_describe_table"),
        Value::from("datanexa_execute_readonly_sql"),
        Value::from("datanexa_policy_check"),
    ];
    let mut unsupported_tools = Vec::new();
    if matches!(kind, DbKind::Jdbc) {
        unsupported_tools.push(json!({
            "name": "datanexa_sample_rows",
            "reason": text.jdbc_sample_rows_unsupported()
        }));
        unsupported_tools.push(json!({
            "name": "datanexa_explain_sql",
            "reason": text.jdbc_explain_unsupported()
        }));
    } else {
        supported_tools.push(Value::from("datanexa_sample_rows"));
        supported_tools.push(Value::from("datanexa_explain_sql"));
    }
    json!({
        "profile": if matches!(kind, DbKind::Jdbc) {
            "generic_jdbc"
        } else {
            db_kind(kind)
        },
        "supported_tools": supported_tools,
        "unsupported_tools": unsupported_tools
    })
}

fn unsupported_tool(tool: &str, connection_id: &str, reason: &str) -> Value {
    json!({
        "unsupported": {
            "tool": tool,
            "connection_id": connection_id,
            "profile": "generic_jdbc",
            "reason": reason
        }
    })
}

fn db_kind(kind: &DbKind) -> &'static str {
    match kind {
        DbKind::Sqlite => "sqlite",
        DbKind::Mysql => "mysql",
        DbKind::Postgres => "postgres",
        DbKind::Jdbc => "jdbc",
    }
}

fn required_string(args: &Value, key: &str) -> anyhow::Result<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.to_string())
        .ok_or_else(|| anyhow::anyhow!("missing required argument: {key}"))
}

fn optional_string(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.to_string())
}

fn parse_db_kind(kind: &str) -> anyhow::Result<DbKind> {
    match kind.to_ascii_lowercase().as_str() {
        "sqlite" => Ok(DbKind::Sqlite),
        "mysql" => Ok(DbKind::Mysql),
        "postgres" | "postgresql" => Ok(DbKind::Postgres),
        "jdbc" => Ok(DbKind::Jdbc),
        _ => Err(anyhow::anyhow!("unsupported database kind: {kind}")),
    }
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost")
}

fn is_local_authority(authority: &str) -> bool {
    Authority::from_str(authority)
        .map(|authority| matches!(authority.host(), "127.0.0.1" | "localhost"))
        .unwrap_or(false)
}

fn is_local_origin(origin: &str) -> bool {
    Uri::from_str(origin)
        .ok()
        .and_then(|uri| {
            let allowed_scheme = matches!(uri.scheme_str(), Some("http" | "https" | "tauri"));
            uri.authority().map(|authority| {
                allowed_scheme && matches!(authority.host(), "127.0.0.1" | "localhost")
            })
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;
    use crate::access_control::AccessControlStore;
    use crate::audit::AuditLogger;
    use crate::config::{AppConfig, ConfigStore};
    use crate::db::DatabaseManager;
    use crate::state::AppState;
    use crate::tool_execution::ExecutionLimits;
    use crate::vault::CredentialVault;

    async fn test_state(root: &Path, port: u16, audit_path: &Path) -> Arc<AppState> {
        let mut config = AppConfig::default();
        config.server.port = port;
        config.server.token = Some("TEST_TOKEN".to_string());
        let store = ConfigStore::for_test(root.join("config.toml"));
        store.save(&config).expect("test config saves");
        let access = AccessControlStore::for_test(root.join("access-control.db"));
        access
            .initialize(&store, &mut config)
            .await
            .expect("test access-control store initializes");
        Arc::new(AppState {
            app_handle: None,
            store,
            config: tokio::sync::RwLock::new(config),
            config_error: std::sync::RwLock::new(None),
            writes: crate::write_operations::WriteManager::for_test(),
            execution_limits: ExecutionLimits::default(),
            config_transaction: tokio::sync::RwLock::new(()),
            snapshot_sequence: tokio::sync::Mutex::new(0),
            vault: CredentialVault::new(),
            audit: AuditLogger::for_test(audit_path.to_path_buf()),
            access,
            db: DatabaseManager::default(),
            jdbc: crate::jdbc::JdbcManager::for_test(),
            jdbc_lifecycle: tokio::sync::Mutex::new(()),
            mcp: tokio::sync::RwLock::new(McpRuntime::default()),
            mcp_lifecycle: tokio::sync::Mutex::new(()),
            plugin_access: crate::plugin_access::PluginAccess::default(),
            plugin_listener: tokio::sync::Mutex::default(),
            mcp_cancellation: tokio::sync::RwLock::new(tokio_util::sync::CancellationToken::new()),
            emergency_disabled: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn test_state_with_failing_store(root: &Path) -> Arc<AppState> {
        let mut config = AppConfig::default();
        config.server.token = Some("TEST_TOKEN".to_string());
        let invalid_target = root.join("config-target");
        std::fs::create_dir(&invalid_target).expect("directory target");
        Arc::new(AppState {
            app_handle: None,
            store: ConfigStore::for_test(invalid_target),
            config: tokio::sync::RwLock::new(config),
            config_error: std::sync::RwLock::new(None),
            writes: crate::write_operations::WriteManager::for_test(),
            execution_limits: ExecutionLimits::default(),
            config_transaction: tokio::sync::RwLock::new(()),
            snapshot_sequence: tokio::sync::Mutex::new(0),
            vault: CredentialVault::new(),
            audit: AuditLogger::for_test(root.join("audit.json")),
            access: AccessControlStore::for_test(root.join("access-control.db")),
            db: DatabaseManager::default(),
            jdbc: crate::jdbc::JdbcManager::for_test(),
            jdbc_lifecycle: tokio::sync::Mutex::new(()),
            mcp: tokio::sync::RwLock::new(McpRuntime::default()),
            mcp_lifecycle: tokio::sync::Mutex::new(()),
            plugin_access: crate::plugin_access::PluginAccess::default(),
            plugin_listener: tokio::sync::Mutex::default(),
            mcp_cancellation: tokio::sync::RwLock::new(tokio_util::sync::CancellationToken::new()),
            emergency_disabled: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn mcp_request(body: Value) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1:17321")
            .header("authorization", "Bearer TEST_TOKEN")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", LATEST_PROTOCOL_VERSION)
            .body(Body::from(body.to_string()))
            .expect("request builds")
    }

    async fn response_json(response: Response) -> Value {
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body reads");
        serde_json::from_slice(&body).expect("response body is JSON")
    }

    async fn free_port() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral listener binds");
        listener.local_addr().expect("local address").port()
    }

    #[test]
    fn rpc_id_distinguishes_notification_from_explicit_null() {
        let notification: JsonRpcRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .expect("notification parses");
        assert!(matches!(notification.id, RpcId::Missing));

        let explicit_null: JsonRpcRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": null,
            "method": "tools/list"
        }))
        .expect("explicit null id parses");
        assert!(matches!(explicit_null.id, RpcId::Present(Value::Null)));
    }

    #[test]
    fn host_and_origin_validation_use_exact_parsing() {
        assert!(is_local_authority("localhost:17321"));
        assert!(is_local_authority("127.0.0.1:17321"));
        assert!(!is_local_authority("localhost.attacker:17321"));
        assert!(!is_local_authority("example.test"));

        assert!(is_local_origin("tauri://localhost"));
        assert!(is_local_origin("http://127.0.0.1:17321"));
        assert!(!is_local_origin("tauri://localhost.attacker"));
        assert!(!is_local_origin("https://example.test"));
    }

    #[test]
    fn protocol_negotiation_preserves_supported_client_versions() {
        let legacy = json!({ "protocolVersion": "2025-03-26" });
        let supported = json!({ "protocolVersion": "2025-06-18" });
        let unsupported = json!({ "protocolVersion": "1900-01-01" });
        assert_eq!(negotiated_protocol_version(Some(&legacy)), "2025-03-26");
        assert_eq!(negotiated_protocol_version(Some(&supported)), "2025-06-18");
        assert_eq!(
            negotiated_protocol_version(Some(&unsupported)),
            "2025-11-25"
        );
    }

    #[test]
    fn tool_input_schemas_are_strict_object_schemas() {
        for tool in tools(&AppConfig::default().tools) {
            let schema = tool
                .get("inputSchema")
                .expect("tool input schema")
                .as_object()
                .expect("input schema is an object");
            assert_eq!(
                schema.get("type"),
                Some(&Value::String("object".to_string()))
            );
            assert_eq!(
                schema.get("additionalProperties"),
                Some(&Value::Bool(false))
            );
            assert!(schema.get("anyOf").is_none());
            assert!(schema.get("oneOf").is_none());
        }
    }

    #[test]
    fn legacy_protocol_results_omit_structured_content() {
        let result = strip_unsupported_structured_content(json!({
            "content": [{ "type": "text", "text": "{}" }],
            "structuredContent": { "value": 1 },
            "isError": false
        }));
        assert!(result.get("structuredContent").is_none());
        assert_eq!(result.get("isError"), Some(&Value::Bool(false)));
    }

    #[tokio::test]
    async fn missing_protocol_header_uses_legacy_http_compatibility() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let state = test_state(
            directory.path(),
            17321,
            &directory.path().join("audit.json"),
        )
        .await;
        let mut request = mcp_request(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list"
        }));
        request.headers_mut().remove("mcp-protocol-version");
        let response = mcp_router(state)
            .oneshot(request)
            .await
            .expect("legacy request response");
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response_json(response).await.get("result").is_some());
    }

    #[tokio::test]
    async fn policy_rejection_marks_tool_completion_as_denied() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let state = test_state(
            directory.path(),
            17321,
            &directory.path().join("audit.json"),
        )
        .await;

        let allowed = call_tool(
            state.clone(),
            AuditActor::unauthenticated(),
            json!({
                "name": "datanexa_policy_check",
                "arguments": { "kind": "sqlite", "sql": "SELECT 1" }
            }),
            &CancellationToken::new(),
        )
        .await
        .expect("allowed policy check");
        assert!(!allowed.denied);
        assert_eq!(allowed.response.get("isError"), Some(&Value::Bool(false)));
        assert!(allowed
            .response
            .get("structuredContent")
            .is_some_and(Value::is_object));
        let text = allowed
            .response
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .expect("structured result text");
        assert_eq!(
            serde_json::from_str::<Value>(text).expect("result text is JSON"),
            allowed.response["structuredContent"]
        );

        let denied = call_tool(
            state,
            AuditActor::unauthenticated(),
            json!({
                "name": "datanexa_policy_check",
                "arguments": { "kind": "sqlite", "sql": "DELETE FROM users" }
            }),
            &CancellationToken::new(),
        )
        .await
        .expect("denied policy check");
        assert!(denied.denied);
        assert_eq!(denied.response.get("isError"), Some(&Value::Bool(false)));
    }

    #[tokio::test]
    async fn http_notification_null_id_validation_and_removed_sse_behave_correctly() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let state = test_state(
            directory.path(),
            17321,
            &directory.path().join("audit.json"),
        )
        .await;
        let router = mcp_router(state);

        let notification = router
            .clone()
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            })))
            .await
            .expect("notification response");
        assert_eq!(notification.status(), StatusCode::ACCEPTED);
        assert!(to_bytes(notification.into_body(), usize::MAX)
            .await
            .expect("notification body reads")
            .is_empty());

        let null_id = router
            .clone()
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "id": null,
                "method": "tools/list"
            })))
            .await
            .expect("null id response");
        assert_eq!(null_id.status(), StatusCode::OK);
        assert_eq!(response_json(null_id).await.get("id"), Some(&Value::Null));

        let bad_host = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "localhost.attacker:17321")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
            ))
            .expect("bad host request");
        assert_eq!(
            router
                .clone()
                .oneshot(bad_host)
                .await
                .expect("bad host response")
                .status(),
            StatusCode::FORBIDDEN
        );

        let mut bad_origin = mcp_request(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list"
        }));
        bad_origin.headers_mut().insert(
            "origin",
            "tauri://localhost.attacker".parse().expect("origin header"),
        );
        assert_eq!(
            router
                .clone()
                .oneshot(bad_origin)
                .await
                .expect("bad origin response")
                .status(),
            StatusCode::FORBIDDEN
        );

        let sse = Request::builder()
            .uri("/sse")
            .body(Body::empty())
            .expect("SSE request");
        assert_eq!(
            router.oneshot(sse).await.expect("SSE response").status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn audit_failure_closes_successful_tool_response() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let invalid_audit_target = directory.path().join("audit-target");
        std::fs::create_dir(&invalid_audit_target).expect("audit directory target");
        let state = test_state(directory.path(), 17321, &invalid_audit_target).await;
        let response = mcp_router(state)
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "datanexa_list_connections",
                    "arguments": {}
                }
            })))
            .await
            .expect("tool response");
        let body = response_json(response).await;
        assert!(body.get("result").is_none());
        assert!(body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .is_some_and(|message| message.contains("audit storage unavailable")));
    }

    #[tokio::test]
    async fn authentication_initialize_tool_errors_and_disabled_audit_are_enforced() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let state = test_state(
            directory.path(),
            17321,
            &directory.path().join("audit.json"),
        )
        .await;
        let router = mcp_router(state.clone());
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string();

        let missing_token = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1:17321")
            .header("content-type", "application/json")
            .body(Body::from(body.clone()))
            .expect("missing token request");
        assert_eq!(
            router
                .clone()
                .oneshot(missing_token)
                .await
                .expect("missing token response")
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let wrong_token = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1:17321")
            .header("authorization", "Bearer WRONG_TEST_TOKEN")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("wrong token request");
        assert_eq!(
            router
                .clone()
                .oneshot(wrong_token)
                .await
                .expect("wrong token response")
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let initialize = router
            .clone()
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18" }
            })))
            .await
            .expect("initialize response");
        assert_eq!(
            response_json(initialize)
                .await
                .pointer("/result/protocolVersion"),
            Some(&Value::String("2025-06-18".to_string()))
        );

        let tool_call = router
            .clone()
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "datanexa_list_connections", "arguments": {} }
            })))
            .await
            .expect("tool call response");
        assert!(response_json(tool_call).await.get("result").is_some());

        let unknown = router
            .clone()
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "unknown/method"
            })))
            .await
            .expect("unknown method response");
        assert_eq!(
            response_json(unknown).await.pointer("/error/code"),
            Some(&Value::Number((-32601).into()))
        );

        state
            .config
            .write()
            .await
            .tools
            .iter_mut()
            .find(|tool| tool.name == "datanexa_list_connections")
            .expect("tool config")
            .enabled = false;
        let disabled = router
            .oneshot(mcp_request(json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "datanexa_list_connections", "arguments": {} }
            })))
            .await
            .expect("disabled tool response");
        assert_eq!(
            response_json(disabled).await.pointer("/result/isError"),
            Some(&Value::Bool(true))
        );
        assert!(state
            .audit
            .list()
            .await
            .expect("audit events load")
            .iter()
            .any(|event| matches!(event.status, AuditStatus::Denied)));
    }

    #[tokio::test]
    async fn failed_server_config_save_does_not_change_runtime() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let state = test_state_with_failing_store(directory.path());
        {
            let mut runtime = state.mcp.write().await;
            runtime.running = true;
            runtime.bound_endpoint = Some("http://127.0.0.1:17321/mcp".to_string());
        }

        let mut server = state.config.read().await.server.clone();
        server.require_token = false;
        assert!(reconfigure(state.clone(), server).await.is_err());
        assert!(state.config.read().await.server.require_token);
        assert!(state.mcp.read().await.running);
    }

    #[tokio::test]
    async fn lifecycle_start_stop_reconfigure_and_failed_candidate_preserve_state() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let initial_port = free_port().await;
        let state = test_state(
            directory.path(),
            initial_port,
            &directory.path().join("audit.json"),
        )
        .await;

        let started = start(state.clone()).await.expect("server starts");
        assert!(started.running);
        assert!(started.endpoint.contains(&initial_port.to_string()));
        tokio::net::TcpStream::connect(("127.0.0.1", initial_port))
            .await
            .expect("initial endpoint accepts connections");

        let occupied = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("occupied listener binds");
        let occupied_port = occupied.local_addr().expect("occupied address").port();
        let mut rejected = state.config.read().await.server.clone();
        rejected.port = occupied_port;
        assert!(reconfigure(state.clone(), rejected).await.is_err());
        let after_rejection = status(&state).await;
        assert!(after_rejection.running);
        assert!(after_rejection.endpoint.contains(&initial_port.to_string()));
        drop(occupied);

        let replacement_port = free_port().await;
        let mut replacement = state.config.read().await.server.clone();
        replacement.port = replacement_port;
        let replaced = reconfigure(state.clone(), replacement)
            .await
            .expect("server reconfigures");
        assert!(replaced.running);
        assert!(replaced.endpoint.contains(&replacement_port.to_string()));
        tokio::net::TcpStream::connect(("127.0.0.1", replacement_port))
            .await
            .expect("replacement endpoint accepts connections");
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", initial_port))
            .await
            .is_err());

        let stopped = stop(state).await;
        assert!(!stopped.running);
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", replacement_port))
                .await
                .is_err()
        );
    }

    #[test]
    fn write_schemas_require_a_reason_and_support_idempotency_lookup() {
        let submit = write_submit_tool();
        let required = submit["inputSchema"]["required"]
            .as_array()
            .expect("submit required list");
        assert!(required.iter().any(|value| value == "reason"));
        assert_eq!(
            submit["inputSchema"]["properties"]["reason"]["minLength"],
            Value::from(1)
        );
        assert_eq!(
            submit["inputSchema"]["properties"]["reason"]["maxLength"],
            Value::from(1024)
        );

        let status = write_status_tool();
        let branches = status["inputSchema"]["anyOf"]
            .as_array()
            .expect("status lookup modes");
        assert!(branches.iter().any(|branch| {
            branch["required"].as_array().is_some_and(|required| {
                required.iter().any(|value| value == "connection_id")
                    && required.iter().any(|value| value == "idempotency_key")
            })
        }));
        assert_eq!(
            status["inputSchema"]["properties"]["wait_ms"]["maximum"],
            Value::from(10000)
        );
        let output = write_output_schema();
        assert_eq!(
            output["oneOf"][0]["properties"]["next_action"]["type"],
            Value::from("object")
        );
        assert_eq!(
            output["oneOf"][0]["properties"]["approval_required"]["type"],
            Value::from("boolean")
        );
        assert_eq!(
            output["oneOf"][0]["properties"]["idempotency_key"]["type"],
            Value::from("string")
        );
        assert_eq!(
            output["oneOf"][1]["properties"]["next_action"]["type"],
            Value::from("object")
        );
    }

    fn write_status_fixture(status: WriteOperationStatus) -> WriteStatus {
        let now = chrono::Utc::now();
        WriteStatus {
            request_id: "request-1".to_string(),
            token_id: "token-1".to_string(),
            connection_id: "connection-1".to_string(),
            operation: crate::write::WriteOperation::Insert,
            schema: "public".to_string(),
            table: "account".to_string(),
            status,
            created_at: now,
            updated_at: now,
            expires_at: now + chrono::Duration::seconds(120),
            revision: 1,
            affected_rows: None,
            error_code: None,
            error_message: None,
            outcome_unknown: false,
        }
    }

    #[test]
    fn write_next_actions_guide_pending_and_terminal_states() {
        let pending = write_next_action(&write_status_fixture(WriteOperationStatus::Pending));
        assert_eq!(pending["type"], Value::from("await_user_approval"));
        assert_eq!(pending["tool"], Value::from(WRITE_STATUS_TOOL));
        assert_eq!(pending["wait_ms"], Value::from(5000));

        let committed = write_next_action(&write_status_fixture(WriteOperationStatus::Committed));
        assert_eq!(committed["type"], Value::from("proceed"));

        let rejected = write_next_action(&write_status_fixture(WriteOperationStatus::Rejected));
        assert_eq!(rejected["type"], Value::from("stop"));

        let unknown = write_next_action(&write_status_fixture(WriteOperationStatus::Unknown));
        assert_eq!(unknown["type"], Value::from("manual_reconcile"));

        assert_eq!(
            write_error_next_action("write_not_found")["type"],
            Value::from("retry_same_key")
        );
        let conflict = write_error_next_action("idempotency_conflict");
        assert_eq!(conflict["type"], Value::from("query_status"));
        assert_eq!(conflict["tool"], Value::from(WRITE_STATUS_TOOL));
    }
}
