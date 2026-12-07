use crate::{plugin_access::PluginGrant, state::AppState};
use anyhow::Context;
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    serve::Listener,
    Json, Router,
};
use serde_json::{json, Map, Value};
use std::{
    collections::VecDeque,
    future::Future,
    io,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{sleep, timeout, Sleep},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const REVISION: u32 = 1;
const BODY_LIMIT: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct ListenerRuntime {
    shutdown: Option<CancellationToken>,
    logs: Arc<Mutex<VecDeque<Log>>>,
}

pub(crate) struct PreparedListener {
    port: u16,
    listener: TcpListener,
}

pub(crate) async fn start(app: &Arc<AppState>) {
    let _lifecycle = app.mcp_lifecycle.lock().await;
    // A settings save may have bound the listener before this startup task ran.
    if app.plugin_listener.lock().await.shutdown.is_some() {
        return;
    }
    let port = app.config.read().await.server.plugin_port();
    match prepare(port).await {
        Ok(listener) => apply(app, listener).await,
        Err(error) => crate::debug_log::error(
            "plugin_api",
            format_args!("Plugin HTTP listener unavailable: {error}"),
        ),
    }
}

pub(crate) async fn prepare(port: u16) -> anyhow::Result<PreparedListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .with_context(|| format!("Unable to bind plugin API at 127.0.0.1:{port}"))?;
    Ok(PreparedListener { port, listener })
}

pub(crate) async fn apply(app: &Arc<AppState>, prepared: PreparedListener) {
    let mut runtime = app.plugin_listener.lock().await;
    if let Some(previous) = runtime.shutdown.take() {
        previous.cancel();
    }
    let PreparedListener { port, listener } = prepared;
    let shutdown = CancellationToken::new();
    let state = Arc::new(Api {
        app: app.clone(),
        host: format!("127.0.0.1:{port}"),
        requests: Semaphore::new(16),
        rate: Mutex::new((Instant::now(), 0)),
        logs: runtime.logs.clone(),
    });
    runtime.shutdown = Some(shutdown.clone());
    tokio::spawn(async move {
        let result = axum::serve(
            LoopbackListener {
                listener,
                connections: Arc::new(Semaphore::new(32)),
            },
            Router::new().fallback(dispatch).with_state(state),
        )
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await;
        if let Err(error) = result {
            crate::debug_log::error(
                "plugin_api",
                format_args!("Plugin HTTP listener stopped: {error}"),
            );
        }
    });
}

struct LoopbackListener {
    listener: TcpListener,
    connections: Arc<Semaphore>,
}

impl Listener for LoopbackListener {
    type Io = BoundedIo;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = match self.listener.accept().await {
                Ok(pair) => pair,
                Err(_) => {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let Ok(permit) = self.connections.clone().try_acquire_owned() else {
                continue;
            };
            return (
                BoundedIo {
                    stream,
                    deadline: Box::pin(sleep(Duration::from_secs(75))),
                    _permit: permit,
                },
                addr,
            );
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

struct BoundedIo {
    stream: TcpStream,
    deadline: Pin<Box<Sleep>>,
    _permit: OwnedSemaphorePermit,
}

impl BoundedIo {
    fn expired(&mut self, cx: &mut TaskContext<'_>) -> io::Result<()> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }
}

impl AsyncRead for BoundedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.expired(cx)?;
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for BoundedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.expired(cx)?;
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.expired(cx)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.expired(cx)?;
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

struct Api {
    app: Arc<AppState>,
    host: String,
    requests: Semaphore,
    rate: Mutex<(Instant, u32)>,
    logs: Arc<Mutex<VecDeque<Log>>>,
}

struct Log {
    grant: String,
    cursor: String,
    at: Instant,
    data: Value,
}

#[derive(Clone, Copy)]
struct Fault {
    status: u16,
    code: &'static str,
    unknown: bool,
}

type ApiResult = Result<(u16, Value), Fault>;

fn fault(status: u16, code: &'static str) -> Fault {
    Fault {
        status,
        code,
        unknown: false,
    }
}
fn invalid() -> Fault {
    fault(400, "invalid_request")
}
fn unavailable() -> Fault {
    fault(503, "unavailable")
}
fn credential() -> Fault {
    fault(401, "invalid_credential")
}

fn access_fault(code: &'static str) -> Fault {
    match code {
        "invalid_request" => invalid(),
        "invalid_credential" => credential(),
        "permission_denied" => fault(403, code),
        "not_found" => fault(404, code),
        "authorization_conflict"
        | "authorization_not_ready"
        | "authorization_already_activated" => fault(409, code),
        "authorization_expired" => fault(410, code),
        "rate_limited" | "approval_busy" | "pending_limit" | "capacity_exceeded" => {
            fault(429, code)
        }
        "mcp_starting" | "mcp_stopping" | "mcp_stopped" | "emergency" | "audit_unavailable" => {
            fault(503, code)
        }
        _ => unavailable(),
    }
}

async fn dispatch(State(api): State<Arc<Api>>, req: Request) -> Response {
    let id = format!("req_{}", Uuid::new_v4().simple());
    let result = handle(&api, req, &id).await;
    let (status, envelope) = match result {
        Ok((status, data)) => (status, json!({"request_id": id, "data": data})),
        Err(e) => {
            let message = match e.status {
                400 => "Invalid request.",
                401 => "Invalid credential.",
                403 => "Access denied.",
                404 => "Resource not found.",
                409 => "Request conflicts with current state.",
                410 => "Resource expired.",
                413 => "Request is too large.",
                415 => "Expected application/json.",
                422 => "Operation could not be processed.",
                429 => "Back off before retrying.",
                504 => "Operation timed out.",
                _ => "Service unavailable.",
            };
            let mut error = json!({"code": e.code, "message": message, "retryable": !e.unknown && matches!(e.status, 429 | 503 | 504)});
            if e.unknown {
                error["outcome_unknown"] = json!(true);
                error["next_action"] = json!("query_write_status");
            }
            (e.status, json!({"request_id": id, "error": error}))
        }
    };
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
        Json(envelope),
    )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if status == 401 {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    if status == 429 {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    }
    response
}

fn single_header<'a>(headers: &'a HeaderMap, name: header::HeaderName) -> Option<&'a str> {
    let values = headers.get_all(name);
    let mut values = values.iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn validate_transport(api: &Api, req: &Request) -> Result<(), Fault> {
    if single_header(req.headers(), header::HOST) != Some(api.host.as_str())
        || req.uri().scheme().is_some()
        || req.uri().authority().is_some()
        || req.headers().keys().any(|name| {
            let name = name.as_str();
            matches!(
                name,
                "origin"
                    | "referer"
                    | "cookie"
                    | "forwarded"
                    | "via"
                    | "proxy-authorization"
                    | "proxy-connection"
                    | "upgrade"
            ) || name.starts_with("sec-fetch-")
                || name.starts_with("x-forwarded-")
                || name.starts_with("access-control-request-")
        })
    {
        return Err(fault(403, "transport_forbidden"));
    }
    let mut rate = api.rate.lock().map_err(|_| unavailable())?;
    if rate.0.elapsed() >= Duration::from_secs(1) {
        *rate = (Instant::now(), 0);
    }
    if rate.1 >= 100 {
        return Err(fault(429, "rate_limited"));
    }
    rate.1 += 1;
    Ok(())
}

async fn ready(app: &AppState, token: &CancellationToken) -> Result<(), Fault> {
    let state = app.plugin_service_state().await;
    match state {
        "ready" if !token.is_cancelled() => Ok(()),
        "mcp_starting" | "mcp_stopping" | "mcp_stopped" | "emergency" => Err(fault(503, state)),
        _ => Err(unavailable()),
    }
}

fn bearer(headers: &HeaderMap) -> Result<&str, Fault> {
    let (scheme, token) = single_header(headers, header::AUTHORIZATION)
        .and_then(|v| v.split_once(' '))
        .ok_or_else(credential)?;
    if !scheme.eq_ignore_ascii_case("Bearer")
        || token.is_empty()
        || token.len() > 1024
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
    {
        return Err(credential());
    }
    Ok(token)
}

fn no_body(headers: &HeaderMap) -> Result<(), Fault> {
    if headers.contains_key(header::TRANSFER_ENCODING)
        || headers.contains_key(header::CONTENT_ENCODING)
        || (headers.contains_key(header::CONTENT_LENGTH)
            && single_header(headers, header::CONTENT_LENGTH) != Some("0"))
    {
        return Err(invalid());
    }
    Ok(())
}

async fn object(
    headers: &HeaderMap,
    body: Body,
    cap: usize,
    token: &CancellationToken,
) -> Result<Map<String, Value>, Fault> {
    let json_content = single_header(headers, header::CONTENT_TYPE).is_some_and(|content| {
        let mut parts = content.split(';').map(str::trim);
        parts
            .next()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("application/json"))
            && parts
                .next()
                .is_none_or(|charset| charset.eq_ignore_ascii_case("charset=utf-8"))
            && parts.next().is_none()
    });
    if !json_content || headers.contains_key(header::CONTENT_ENCODING) {
        return Err(fault(415, "unsupported_media_type"));
    }
    if single_header(headers, header::CONTENT_LENGTH)
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|len| len > cap as u64)
    {
        return Err(fault(413, "request_too_large"));
    }
    let bytes = tokio::select! {
        biased;
        _ = token.cancelled() => return Err(unavailable()),
        data = timeout(Duration::from_secs(5), to_bytes(body, cap)) => data.map_err(|_| invalid())?,
    }
    .map_err(|e| {
        if std::error::Error::source(&e)
            .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
        {
            fault(413, "request_too_large")
        } else {
            invalid()
        }
    })?;
    let StrictJson(Value::Object(map)) = serde_json::from_slice(&bytes).map_err(|_| invalid())?
    else {
        return Err(invalid());
    };
    Ok(map)
}

// Reject duplicate keys throughout the input, including typed write values.
struct StrictJson(Value);
impl<'de> serde::Deserialize<'de> for StrictJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = StrictJson;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON with unique object keys")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<StrictJson, E> {
                Ok(StrictJson(json!(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<StrictJson, E> {
                Ok(StrictJson(json!(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<StrictJson, E> {
                Ok(StrictJson(json!(v)))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<StrictJson, E> {
                Ok(StrictJson(json!(v)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<StrictJson, E> {
                Ok(StrictJson(json!(v)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<StrictJson, E> {
                Ok(StrictJson(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<StrictJson, A::Error> {
                let mut out = Vec::new();
                while let Some(StrictJson(v)) = seq.next_element()? {
                    out.push(v);
                }
                Ok(StrictJson(Value::Array(out)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<StrictJson, A::Error> {
                let mut out = Map::new();
                while let Some((key, StrictJson(value))) = map.next_entry()? {
                    if out.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("Duplicate object key"));
                    }
                }
                Ok(StrictJson(Value::Object(out)))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

async fn handle(api: &Api, req: Request, trace: &str) -> ApiResult {
    validate_transport(api, &req)?;
    let _permit = api
        .requests
        .try_acquire()
        .map_err(|_| fault(429, "capacity_exceeded"))?;
    let app = &api.app;
    if req.method() == Method::GET && req.uri().path() == "/plugin-api/status" {
        no_body(req.headers())?;
        if req.uri().query().is_some() {
            return Err(invalid());
        }
        return Ok((
            200,
            json!({"service_state": app.plugin_service_state().await}),
        ));
    }
    let token = app.mcp_cancellation_token().await;
    ready(app, &token).await?;
    let (parts, body) = req.into_parts();
    let path = parts
        .uri
        .path()
        .strip_prefix("/plugin-api/")
        .ok_or_else(|| fault(404, "not_found"))?;
    let segments: Vec<_> = path.split('/').collect();
    let query = parts.uri.query();
    let post = parts.method == Method::POST;
    let get = parts.method == Method::GET;
    let headers = &parts.headers;
    match (get, post, segments.as_slice()) {
        (true, _, ["compatibility"]) => {
            no_query(query)?;
            no_body(headers)?;
            ready(app, &token).await?;
            return Ok((
                200,
                json!({"supported_major_versions": [1], "revisions_by_major": {"1": REVISION}, "protocol_features": ["authorization_activation", "tool_discovery", "own_logs", "write_receipt_lookup"]}),
            ));
        }
        (_, true, ["v1", "authorizations"]) => {
            no_query(query)?;
            let data = object(headers, body, 4096, &token).await?;
            if data.get("agent_version").is_some_and(Value::is_null) {
                return Err(invalid());
            }
            let input: crate::plugin_access::AuthorizationInput =
                serde_json::from_value(Value::Object(data)).map_err(|_| invalid())?;
            ready(app, &token).await?;
            let (receipt, is_new) = app
                .plugin_access
                .begin(input, token.clone())
                .map_err(|e| access_fault(e.code))?;
            if is_new {
                if crate::plugin_approval::busy(app) {
                    app.plugin_access.cancel(&receipt.authorization_id);
                    return Err(fault(429, "approval_busy"));
                }
                let presented = tokio::select! {
                    biased;
                    _ = token.cancelled() => false,
                    result = timeout(Duration::from_secs(5), crate::plugin_approval::present(app, &receipt.authorization_id)) => matches!(result, Ok(Ok(()))),
                };
                if !presented {
                    app.plugin_access.cancel(&receipt.authorization_id);
                    ready(app, &token).await?;
                    if crate::plugin_approval::busy(app) {
                        return Err(fault(429, "approval_busy"));
                    }
                    return Err(unavailable());
                }
            }
            ready(app, &token).await?;
            return Ok((202, json!(receipt)));
        }
        (_, true, ["v1", "authorizations", id, operation @ ("poll" | "exchange")]) => {
            no_query(query)?;
            let id = path_identifier(id)?;
            let data = object(headers, body, 2048, &token).await?;
            fields(&data, &["poll_verifier"], &[])?;
            let proof = required_text(&data, "poll_verifier")?;
            if proof.len() != 43
                || !proof
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            {
                return Err(invalid());
            }
            ready(app, &token).await?;
            let data = if *operation == "poll" {
                json!(app
                    .plugin_access
                    .poll(&id, proof)
                    .map_err(|e| access_fault(e.code))?)
            } else {
                json!(app
                    .plugin_access
                    .exchange(&id, proof)
                    .map_err(|e| access_fault(e.code))?)
            };
            ready(app, &token).await?;
            return Ok((200, data));
        }
        (_, true, ["v1", "authorizations", id, "activate"]) => {
            no_query(query)?;
            no_body(headers)?;
            let bearer = bearer(headers)?;
            let id = path_identifier(id)?;
            let _lifecycle = app.mcp_lifecycle.lock().await;
            ready(app, &token).await?;
            let grant = app
                .plugin_access
                .activate(&id, bearer)
                .map_err(|e| access_fault(e.code))?;
            recheck(app, &token, bearer, &grant).await?;
            return Ok((200, json!({"grant_id": grant.id, "status": "active"})));
        }
        _ => {}
    }
    let route = match (get, post, segments.as_slice()) {
        (true, _, ["v1", "status"]) => Route::Status,
        (true, _, ["v1", "tools"]) => Route::Discover,
        (true, _, ["v1", "logs"]) => Route::Logs,
        (true, _, ["v1", "connections"]) => Route::Tool(
            "datanexa_list_connections",
            "connections.list",
            None,
            Shape::None,
        ),
        (true, _, ["v1", "connections", id, "schema"]) => Route::Tool(
            "datanexa_get_schema",
            "schema.read",
            Some(("connection_id", id)),
            Shape::None,
        ),
        (_, true, ["v1", "connections", id, "tables", "describe"]) => Route::Tool(
            "datanexa_describe_table",
            "tables.describe",
            Some(("connection_id", id)),
            Shape::Table,
        ),
        (_, true, ["v1", "connections", id, "rows", "sample"]) => Route::Tool(
            "datanexa_sample_rows",
            "rows.sample",
            Some(("connection_id", id)),
            Shape::Sample,
        ),
        (_, true, ["v1", "connections", id, "queries"]) => Route::Tool(
            "datanexa_execute_readonly_sql",
            "queries.read",
            Some(("connection_id", id)),
            Shape::Sql,
        ),
        (_, true, ["v1", "connections", id, "queries", "explain"]) => Route::Tool(
            "datanexa_explain_sql",
            "queries.explain",
            Some(("connection_id", id)),
            Shape::Sql,
        ),
        (_, true, ["v1", "connections", id, "queries", "policy-check"]) => Route::Tool(
            "datanexa_policy_check",
            "policy.check",
            Some(("connection_id", id)),
            Shape::Sql,
        ),
        (_, true, ["v1", "queries", "policy-check"]) => Route::Tool(
            "datanexa_policy_check",
            "policy.check",
            None,
            Shape::Dialect,
        ),
        (true, _, ["v1", "connections", id, "write-targets"]) => Route::Tool(
            "datanexa_list_write_targets",
            "writes.targets",
            Some(("connection_id", id)),
            Shape::Targets,
        ),
        (_, true, ["v1", "connections", id, "writes"]) => Route::Tool(
            "datanexa_submit_write",
            "writes.submit",
            Some(("connection_id", id)),
            Shape::Write,
        ),
        (true, _, ["v1", "writes", id]) => Route::Tool(
            "datanexa_get_write_status",
            "writes.status",
            Some(("request_id", id)),
            Shape::Receipt,
        ),
        (_, true, ["v1", "connections", id, "writes", "status"]) => Route::Tool(
            "datanexa_get_write_status",
            "writes.status",
            Some(("connection_id", id)),
            Shape::Lookup,
        ),
        _ => return Err(fault(404, "not_found")),
    };
    let bearer = bearer(headers)?;
    let grant = app
        .plugin_access
        .authenticate(bearer)
        .map_err(|e| access_fault(e.code))?;
    let result = match route {
        Route::Status => {
            no_query(query)?;
            no_body(headers)?;
            Ok((
                200,
                json!({"grant_id": grant.id, "app_version": env!("CARGO_PKG_VERSION"), "revision": REVISION, "expires_at": grant.expires_at}),
            ))
        }
        Route::Discover => {
            no_query(query)?;
            no_body(headers)?;
            Ok((
                200,
                json!({"tools": crate::plugin_tools::discover(app, &grant).await}),
            ))
        }
        Route::Logs => {
            no_body(headers)?;
            if !grant.logs_allowed {
                return Err(fault(403, "permission_denied"));
            }
            let retention_days = app.config.read().await.settings.audit_retention_days;
            Ok((200, log_page(api, &grant.id, query, retention_days)?))
        }
        Route::Tool(tool, capability, parameter, shape) => {
            let mut args = if post {
                no_query(query)?;
                object(headers, body, BODY_LIMIT, &token).await?
            } else {
                no_body(headers)?;
                match shape {
                    Shape::Targets => query_map(query, &["target_id"], &[])?,
                    Shape::Receipt => query_map(query, &[], &["wait_ms"])?,
                    _ => {
                        no_query(query)?;
                        Map::new()
                    }
                }
            };
            shape.validate(&args)?;
            if let Some((key, value)) = parameter {
                args.insert(key.into(), json!(path_identifier(value)?));
            }
            recheck(app, &token, bearer, &grant).await?;
            let started = Instant::now();
            let execution = token.child_token();
            let _cancel = execution.clone().drop_guard();
            let submitted = tool == "datanexa_submit_write";
            let revoked = app
                .plugin_access
                .call_cancellation(&grant)
                .map_err(|e| access_fault(e.code))?;
            let operation = timeout(
                REQUEST_TIMEOUT,
                crate::plugin_tools::execute(
                    app,
                    &grant,
                    tool,
                    Value::Object(args),
                    execution,
                    token.clone(),
                ),
            );
            let result = tokio::select! {
                biased;
                _ = revoked.cancelled() => Err(Fault { status: 403, code: "permission_denied", unknown: submitted }),
                result = operation => match result {
                Ok(value) => value.map_err(|e| Fault {
                    status: e.status,
                    code: e.code,
                    unknown: e.outcome_unknown,
                }),
                Err(_) => Err(Fault {
                    status: 504,
                    code: if submitted {
                        "submit_timeout"
                    } else {
                        "operation_timeout"
                    },
                    unknown: submitted,
                }),
                },
            };
            let retention_days = app.config.read().await.settings.audit_retention_days;
            let result = match recheck(app, &token, bearer, &grant).await {
                Ok(()) => result,
                Err(mut error) => {
                    error.unknown = submitted;
                    Err(error)
                }
            };
            // Plugin calls drive the same Overview pulse as MCP calls.
            crate::mcp::emit_mcp_tool_call_completed(app, result.is_err());
            log_event(
                api,
                &grant.id,
                trace,
                capability,
                started,
                &result,
                retention_days,
            )?;
            return result;
        }
    };
    recheck(app, &token, bearer, &grant).await?;
    result
}

enum Route<'a> {
    Status,
    Discover,
    Logs,
    Tool(
        &'static str,
        &'static str,
        Option<(&'static str, &'a str)>,
        Shape,
    ),
}

#[derive(Clone, Copy)]
enum Shape {
    None,
    Table,
    Sample,
    Sql,
    Dialect,
    Targets,
    Receipt,
    Lookup,
    Write,
}

impl Shape {
    fn validate(self, data: &Map<String, Value>) -> Result<(), Fault> {
        match self {
            Self::None => fields(data, &[], &[]),
            Self::Table | Self::Sample => {
                fields(
                    data,
                    &["table"],
                    if matches!(self, Self::Sample) {
                        &["schema", "limit"]
                    } else {
                        &["schema"]
                    },
                )?;
                required_text(data, "table")?;
                optional_text(data, "schema")?;
                integer(data, "limit", 1, 5000)
            }
            Self::Sql | Self::Dialect => {
                if matches!(self, Self::Dialect) {
                    fields(data, &["sql", "kind"], &["max_rows"])?;
                    if !matches!(
                        required_text(data, "kind")?,
                        "sqlite" | "mysql" | "postgres" | "postgresql" | "jdbc"
                    ) {
                        return Err(invalid());
                    }
                    integer(data, "max_rows", 1, 5000)?;
                } else {
                    fields(data, &["sql"], &[])?;
                }
                required_text(data, "sql").map(drop)
            }
            Self::Targets => {
                if let Some(target) = optional_text(data, "target_id")? {
                    identifier(target)?;
                }
                Ok(())
            }
            Self::Receipt => integer(data, "wait_ms", 0, 10000),
            Self::Lookup => {
                fields(data, &["idempotency_key"], &["wait_ms"])?;
                idempotency(data)?;
                integer(data, "wait_ms", 0, 10000)
            }
            Self::Write => validate_write(data),
        }
    }
}

fn validate_write(data: &Map<String, Value>) -> Result<(), Fault> {
    fields(
        data,
        &["operation", "idempotency_key", "reason"],
        &["target_id", "schema", "table", "values", "primary_key"],
    )?;
    idempotency(data)?;
    let reason = required_text(data, "reason")?;
    if reason.trim().is_empty() || reason.chars().count() > 1024 {
        return Err(invalid());
    }
    let target = optional_text(data, "target_id")?
        .map(identifier)
        .transpose()?;
    let schema = optional_text(data, "schema")?;
    let table = optional_text(data, "table")?;
    if schema.is_some() != table.is_some() || (target.is_none() && schema.is_none()) {
        return Err(invalid());
    }
    let values = typed_values(data, "values")?;
    let key = typed_values(data, "primary_key")?;
    if key.is_some_and(Map::is_empty) {
        return Err(invalid());
    }
    match required_text(data, "operation")? {
        "insert" if values.is_some() && key.is_none() => Ok(()),
        "update" if values.is_some_and(|v| !v.is_empty()) && key.is_some() => Ok(()),
        "delete" if values.is_none() && key.is_some() => Ok(()),
        _ => Err(invalid()),
    }
}

fn typed_values<'a>(
    data: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, Fault> {
    let Some(value) = data.get(key) else {
        return Ok(None);
    };
    let values = value.as_object().ok_or_else(invalid)?;
    for value in values.values() {
        let item = value.as_object().ok_or_else(invalid)?;
        match required_text(item, "type")? {
            "null" => fields(item, &["type"], &[])?,
            kind => {
                fields(item, &["type", "value"], &[])?;
                match (&item["value"], kind) {
                    (Value::Bool(_), "boolean") | (Value::String(_), "text") => {}
                    (Value::String(v), "number") if !v.is_empty() => {}
                    _ => return Err(invalid()),
                }
            }
        }
    }
    Ok(Some(values))
}

fn idempotency(data: &Map<String, Value>) -> Result<(), Fault> {
    let key = required_text(data, "idempotency_key")?;
    if key.len() > 128
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
    {
        return Err(invalid());
    }
    Ok(())
}

fn fields(data: &Map<String, Value>, required: &[&str], optional: &[&str]) -> Result<(), Fault> {
    if required.iter().any(|key| !data.contains_key(*key))
        || data
            .keys()
            .any(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return Err(invalid());
    }
    Ok(())
}

fn required_text<'a>(data: &'a Map<String, Value>, key: &str) -> Result<&'a str, Fault> {
    optional_text(data, key)?.ok_or_else(invalid)
}

fn optional_text<'a>(data: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, Fault> {
    data.get(key)
        .map(|v| v.as_str().filter(|s| !s.is_empty()).ok_or_else(invalid))
        .transpose()
}

fn integer(data: &Map<String, Value>, key: &str, lower: u64, upper: u64) -> Result<(), Fault> {
    if data
        .get(key)
        .is_some_and(|v| !v.as_u64().is_some_and(|v| (lower..=upper).contains(&v)))
    {
        return Err(invalid());
    }
    Ok(())
}

fn identifier(id: &str) -> Result<&str, Fault> {
    if id.is_empty()
        || id.chars().count() > 128
        || id
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#'))
    {
        return Err(invalid());
    }
    Ok(id)
}

fn path_identifier(raw: &str) -> Result<std::borrow::Cow<'_, str>, Fault> {
    let decoded = urlencoding::decode(raw).map_err(|_| invalid())?;
    identifier(&decoded)?;
    Ok(decoded)
}

fn no_query(query: Option<&str>) -> Result<(), Fault> {
    if query.is_some() {
        Err(invalid())
    } else {
        Ok(())
    }
}

fn query_map(
    query: Option<&str>,
    strings: &[&str],
    integers: &[&str],
) -> Result<Map<String, Value>, Fault> {
    let mut result = Map::new();
    if let Some(query) = query {
        if query.len() > 2048 {
            return Err(invalid());
        }
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or_else(invalid)?;
            let value = urlencoding::decode(value).map_err(|_| invalid())?;
            let value = if strings.contains(&key) {
                json!(value)
            } else if integers.contains(&key)
                && !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_digit())
            {
                json!(value.parse::<u64>().map_err(|_| invalid())?)
            } else {
                return Err(invalid());
            };
            if result.insert(key.into(), value).is_some() {
                return Err(invalid());
            }
        }
    }
    Ok(result)
}

async fn recheck(
    app: &AppState,
    token: &CancellationToken,
    bearer: &str,
    grant: &PluginGrant,
) -> Result<(), Fault> {
    ready(app, token).await?;
    let current = app
        .plugin_access
        .authenticate(bearer)
        .map_err(|e| access_fault(e.code))?;
    if current.id != grant.id || current.revision != grant.revision {
        return Err(fault(403, "permission_denied"));
    }
    if token.is_cancelled() {
        return Err(unavailable());
    }
    Ok(())
}

fn log_ttl(retention_days: u32) -> Duration {
    Duration::from_secs(u64::from(retention_days.min(7)) * 24 * 60 * 60)
}

fn log_event(
    api: &Api,
    grant: &str,
    id: &str,
    operation: &str,
    started: Instant,
    result: &ApiResult,
    retention_days: u32,
) -> Result<(), Fault> {
    let mut logs = api
        .logs
        .lock()
        .map_err(|_| fault(503, "audit_unavailable"))?;
    let ttl = log_ttl(retention_days);
    logs.retain(|log| log.at.elapsed() < ttl);
    if ttl.is_zero() {
        return Ok(());
    }
    if logs.iter().filter(|entry| entry.grant == grant).count() >= 1000 {
        if let Some(index) = logs.iter().position(|entry| entry.grant == grant) {
            logs.remove(index);
        }
    }
    if logs.len() >= 8192 {
        logs.pop_front();
    }
    let outcome = match result {
        Ok((_, value))
            if value
                .get("policy")
                .unwrap_or(value)
                .get("allowed")
                .and_then(Value::as_bool)
                == Some(false) =>
        {
            "denied"
        }
        Ok(_) => "allowed",
        Err(e) if e.status == 504 => "timeout",
        Err(e) if matches!(e.status, 401 | 403 | 404) => "denied",
        Err(_) => "error",
    };
    let mut data = json!({"timestamp": chrono::Utc::now(), "request_id": id, "operation": operation, "outcome": outcome, "duration_ms": started.elapsed().as_millis() as u64});
    if let Err(e) = result {
        data["error_code"] = json!(e.code);
    }
    logs.push_back(Log {
        grant: grant.into(),
        cursor: Uuid::new_v4().simple().to_string(),
        at: Instant::now(),
        data,
    });
    Ok(())
}

fn log_page(
    api: &Api,
    grant: &str,
    query: Option<&str>,
    retention_days: u32,
) -> Result<Value, Fault> {
    let query = query_map(query, &["cursor"], &["limit"])?;
    integer(&query, "limit", 1, 100)?;
    let limit = query.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let cursor = optional_text(&query, "cursor")?;
    let mut logs = api
        .logs
        .lock()
        .map_err(|_| fault(503, "audit_unavailable"))?;
    logs.retain(|log| log.at.elapsed() < log_ttl(retention_days));
    let mut own = logs.iter().rev().filter(|entry| entry.grant == grant);
    if let Some(cursor) = cursor {
        own.find(|entry| entry.cursor == cursor)
            .ok_or_else(|| fault(410, "cursor_expired"))?;
    }
    let page: Vec<_> = own.by_ref().take(limit).collect();
    let next_cursor = if own.next().is_some() {
        page.last().map(|entry| entry.cursor.as_str())
    } else {
        None
    };
    Ok(
        json!({"items": page.iter().map(|entry| &entry.data).collect::<Vec<_>>(), "next_cursor": next_cursor}),
    )
}
