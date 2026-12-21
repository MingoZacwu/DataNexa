use crate::{
    plugin_access::{GrantUpdate, PluginEvent, PluginGrant},
    state::AppState,
};
use anyhow::Context;
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    serve::Listener,
    Json, Router,
};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, VecDeque},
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
    sync::{broadcast::error::RecvError, OwnedSemaphorePermit, Semaphore},
    time::{sleep, timeout, Instant as TokioInstant, Sleep},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const REVISION: u32 = 2;
const BODY_LIMIT: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(75);
const SSE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const MAX_SSE_PER_GRANT: usize = 4;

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
        requests: Arc::new(Semaphore::new(24)),
        long_polls: Arc::new(Semaphore::new(16)),
        event_streams: Arc::new(Semaphore::new(16)),
        grant_streams: Arc::new(Mutex::new(HashMap::new())),
        rate: Mutex::new((Instant::now(), 0)),
        logs: runtime.logs.clone(),
    });
    runtime.shutdown = Some(shutdown.clone());
    tokio::spawn(async move {
        let result = axum::serve(
            LoopbackListener {
                listener,
                connections: Arc::new(Semaphore::new(64)),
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
            let permit = match self.connections.clone().acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let (stream, addr) = match self.listener.accept().await {
                Ok(pair) => pair,
                Err(_) => {
                    drop(permit);
                    sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            return (
                BoundedIo {
                    stream,
                    deadline: Box::pin(sleep(IDLE_CONNECTION_TIMEOUT)),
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
    fn check_idle(&mut self, cx: &mut TaskContext<'_>) -> io::Result<()> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }

    fn refresh_idle(&mut self) {
        self.deadline
            .as_mut()
            .reset(TokioInstant::now() + IDLE_CONNECTION_TIMEOUT);
    }
}

impl AsyncRead for BoundedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check_idle(cx)?;
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.stream).poll_read(cx, buf);
        if matches!(&poll, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.refresh_idle();
        }
        poll
    }
}

impl AsyncWrite for BoundedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check_idle(cx)?;
        let poll = Pin::new(&mut self.stream).poll_write(cx, buf);
        if matches!(&poll, Poll::Ready(Ok(written)) if *written > 0) {
            self.refresh_idle();
        }
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.check_idle(cx)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.check_idle(cx)?;
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

struct Api {
    app: Arc<AppState>,
    host: String,
    requests: Arc<Semaphore>,
    long_polls: Arc<Semaphore>,
    event_streams: Arc<Semaphore>,
    grant_streams: Arc<Mutex<HashMap<String, usize>>>,
    rate: Mutex<(Instant, u32)>,
    logs: Arc<Mutex<VecDeque<Log>>>,
}

struct GrantStreamGuard {
    grant_id: String,
    grant_streams: Arc<Mutex<HashMap<String, usize>>>,
    _global_permit: OwnedSemaphorePermit,
}

impl Drop for GrantStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.grant_streams.lock() {
            if let Some(count) = map.get_mut(&self.grant_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(&self.grant_id);
                }
            }
        }
    }
}

struct Log {
    grant: String,
    connection_id: Option<String>,
    cursor: String,
    at: Instant,
    data: Value,
}

#[derive(Clone)]
struct Fault {
    status: u16,
    code: &'static str,
    detail: Option<String>,
    database_code: Option<String>,
    unknown: bool,
}

type ApiResult = Result<(u16, Value), Fault>;

fn fault(status: u16, code: &'static str) -> Fault {
    Fault {
        status,
        code,
        detail: None,
        database_code: None,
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
        "permission_denied" | "grant_paused" => fault(403, code),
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
    if req.method() == Method::GET && req.uri().path() == "/plugin-api/v1/events" {
        return match handle_events(&api, req, &id).await {
            Ok(response) => response,
            Err(error) => build_json_response(&id, Err(error)),
        };
    }
    let result = handle(&api, req, &id).await;
    build_json_response(&id, result)
}

fn build_json_response(id: &str, result: ApiResult) -> Response {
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
            let mut error = json!({
                "code": e.code,
                "message": message,
                "retryable": !e.unknown && matches!(e.status, 429 | 503 | 504)
            });
            if let Some(detail) = e.detail {
                error["detail"] = json!(detail);
            }
            if let Some(db_code) = e.database_code {
                error["database_code"] = json!(db_code);
            }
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
    if rate.1 >= 250 {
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

fn format_sse_frame(event: &str, payload: &Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {payload}\n\n"))
}

async fn handle_events(api: &Arc<Api>, req: Request, trace: &str) -> Result<Response, Fault> {
    validate_transport(api, &req)?;
    no_body(req.headers())?;
    no_query(req.uri().query())?;
    let app = &api.app;
    let token = app.mcp_cancellation_token().await;
    ready(app, &token).await?;
    let bearer_token = bearer(req.headers())?;
    let grant = app
        .plugin_access
        .authenticate(bearer_token)
        .map_err(|e| access_fault(e.code))?;
    let global_permit = api
        .event_streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| fault(429, "capacity_exceeded"))?;
    {
        let mut per_grant = api.grant_streams.lock().map_err(|_| unavailable())?;
        let count = per_grant.entry(grant.id.clone()).or_insert(0);
        if *count >= MAX_SSE_PER_GRANT {
            return Err(fault(429, "capacity_exceeded"));
        }
        *count += 1;
    }
    let guard = GrantStreamGuard {
        grant_id: grant.id.clone(),
        grant_streams: api.grant_streams.clone(),
        _global_permit: global_permit,
    };
    let rx = app.plugin_access.subscribe_events();
    let initial = format_sse_frame(
        "connected",
        &json!({
            "request_id": trace,
            "grant_id": grant.id,
            "revision": grant.revision,
            "expires_at": grant.expires_at,
            "service_state": "ready",
        }),
    );

    struct StreamState {
        app: Arc<AppState>,
        grant_id: String,
        token: CancellationToken,
        rx: tokio::sync::broadcast::Receiver<PluginEvent>,
        initial: Option<Bytes>,
        done: bool,
        _guard: GrantStreamGuard,
    }

    let state = StreamState {
        app: app.clone(),
        grant_id: grant.id,
        token,
        rx,
        initial: Some(initial),
        done: false,
        _guard: guard,
    };

    let stream = futures_util::stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        if let Some(first) = state.initial.take() {
            return Some((Ok::<Bytes, io::Error>(first), state));
        }
        loop {
            let heartbeat = sleep(SSE_HEARTBEAT_INTERVAL);
            tokio::select! {
                biased;
                _ = state.token.cancelled() => {
                    state.done = true;
                    let service_state = state.app.plugin_service_state().await;
                    let frame = format_sse_frame("service.stopping", &json!({
                        "service_state": service_state,
                    }));
                    return Some((Ok(frame), state));
                }
                recv = state.rx.recv() => {
                    match recv {
                        Ok(PluginEvent::GrantRevoked { grant_id }) if grant_id == state.grant_id => {
                            state.done = true;
                            let frame = format_sse_frame("grant.revoked", &json!({
                                "grant_id": grant_id,
                            }));
                            return Some((Ok(frame), state));
                        }
                        Ok(PluginEvent::GrantUpdated { grant_id, revision, status, expires_at }) if grant_id == state.grant_id => {
                            if status != "active" {
                                state.done = true;
                            }
                            let frame = format_sse_frame("grant.updated", &json!({
                                "grant_id": grant_id,
                                "revision": revision,
                                "status": status,
                                "expires_at": expires_at,
                            }));
                            return Some((Ok(frame), state));
                        }
                        Ok(PluginEvent::CatalogChanged) => {
                            if !state.app.plugin_access.get(&state.grant_id).is_some_and(|g| g.is_active()) {
                                return None;
                            }
                            let frame = format_sse_frame("connections.changed", &json!({
                                "timestamp": chrono::Utc::now(),
                            }));
                            return Some((Ok(frame), state));
                        }
                        Ok(PluginEvent::WriteStatusChanged { grant_id, status }) if grant_id == state.grant_id => {
                            let receipt = crate::plugin_tools::receipt(status);
                            let frame = format_sse_frame("write.status_changed", &receipt);
                            return Some((Ok(frame), state));
                        }
                        Ok(_) => continue,
                        Err(RecvError::Lagged(missed)) => {
                            let frame = format_sse_frame("resync_required", &json!({
                                "missed_events": missed,
                            }));
                            return Some((Ok(frame), state));
                        }
                        Err(RecvError::Closed) => return None,
                    }
                }
                _ = heartbeat => {
                    if !state.app.plugin_access.get(&state.grant_id).is_some_and(|g| g.is_active()) {
                        state.done = true;
                        let frame = format_sse_frame("grant.expired", &json!({
                            "grant_id": state.grant_id,
                        }));
                        return Some((Ok(frame), state));
                    }
                    return Some((Ok(Bytes::from_static(b": heartbeat\n\n")), state));
                }
            }
        }
    });

    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

async fn handle(api: &Api, req: Request, trace: &str) -> ApiResult {
    validate_transport(api, &req)?;
    let app = &api.app;
    if req.method() == Method::GET && req.uri().path() == "/plugin-api/status" {
        let _permit = api
            .requests
            .try_acquire()
            .map_err(|_| fault(429, "capacity_exceeded"))?;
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
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_query(query)?;
            no_body(headers)?;
            ready(app, &token).await?;
            return Ok((
                200,
                json!({
                    "supported_major_versions": [1],
                    "revisions_by_major": {"1": REVISION},
                    "protocol_features": [
                        "authorization_activation",
                        "tool_discovery",
                        "own_logs",
                        "write_receipt_lookup",
                        "batch_describe",
                        "catalog_search",
                        "grant_lifecycle",
                        "event_stream",
                        "policy_static_analysis",
                        "error_details"
                    ]
                }),
            ));
        }
        (_, true, ["v1", "authorizations"]) => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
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
            let semaphore = if *operation == "poll" {
                &api.long_polls
            } else {
                &api.requests
            };
            let _permit = semaphore
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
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
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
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
        (_, true, ["v1", "grant", "revoke"]) => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_query(query)?;
            no_body(headers)?;
            let bearer = bearer(headers)?;
            ready(app, &token).await?;
            let grant = app
                .plugin_access
                .authenticate_revocable(bearer)
                .map_err(|e| access_fault(e.code))?;
            app.writes
                .invalidate_token(&grant.id)
                .await
                .map_err(|_| unavailable())?;
            let _transaction = app.config_transaction.write().await;
            app.writes
                .invalidate_token(&grant.id)
                .await
                .map_err(|_| unavailable())?;
            app.plugin_access
                .update(&grant.id, GrantUpdate::Delete)
                .map_err(|e| access_fault(e.code))?;
            return Ok((200, json!({"grant_id": grant.id, "status": "revoked"})));
        }
        (_, true, ["v1", "grant", "renew"]) => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_query(query)?;
            no_body(headers)?;
            let bearer = bearer(headers)?;
            ready(app, &token).await?;
            let renewed = app
                .plugin_access
                .renew(bearer)
                .map_err(|e| access_fault(e.code))?;
            recheck(app, &token, bearer, &renewed).await?;
            return Ok((
                200,
                json!({
                    "grant_id": renewed.id,
                    "status": "active",
                    "revision": renewed.revision,
                    "expires_at": renewed.expires_at,
                }),
            ));
        }
        _ => {}
    }

    let route = match (get, post, segments.as_slice()) {
        (true, _, ["v1", "status"]) => Route::Status,
        (true, _, ["v1", "tools"]) => Route::Discover,
        (true, _, ["v1", "logs"]) => Route::Logs,
        (true, _, ["v1", "connections", id, "catalog"]) => Route::Catalog(id),
        (_, true, ["v1", "connections", id, "tables", "batch-describe"]) => {
            Route::BatchDescribe(id)
        }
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

    match route {
        Route::Status => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_query(query)?;
            no_body(headers)?;
            recheck(app, &token, bearer, &grant).await?;
            Ok((
                200,
                json!({"grant_id": grant.id, "app_version": env!("CARGO_PKG_VERSION"), "revision": REVISION, "grant_revision": grant.revision, "expires_at": grant.expires_at}),
            ))
        }
        Route::Discover => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_query(query)?;
            no_body(headers)?;
            let tools = crate::plugin_tools::discover(app, &grant).await;
            recheck(app, &token, bearer, &grant).await?;
            Ok((200, json!({"tools": tools})))
        }
        Route::Logs => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_body(headers)?;
            if !grant.logs_allowed {
                return Err(fault(403, "permission_denied"));
            }
            let retention_days = app.config.read().await.settings.audit_retention_days;
            let page = log_page(api, &grant.id, query, retention_days)?;
            recheck(app, &token, bearer, &grant).await?;
            Ok((200, page))
        }
        Route::BatchDescribe(raw_connection_id) => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_query(query)?;
            let connection_id = path_identifier(raw_connection_id)?.into_owned();
            let args = object(headers, body, BODY_LIMIT, &token).await?;
            let targets = parse_batch_tables(&args)?;
            recheck(app, &token, bearer, &grant).await?;
            let started = Instant::now();
            let execution = token.child_token();
            let _cancel = execution.clone().drop_guard();
            let revoked = app
                .plugin_access
                .call_cancellation(&grant)
                .map_err(|e| access_fault(e.code))?;
            let operation = timeout(
                REQUEST_TIMEOUT,
                crate::plugin_tools::execute_batch_describe(
                    app,
                    &grant,
                    &connection_id,
                    targets,
                    execution,
                ),
            );
            let result = tokio::select! {
                biased;
                _ = revoked.cancelled() => Err(fault(403, "permission_denied")),
                outcome = operation => match outcome {
                    Ok(value) => value.map_err(tool_fault),
                    Err(_) => Err(fault(504, "operation_timeout")),
                },
            };
            let retention_days = app.config.read().await.settings.audit_retention_days;
            let result = match recheck(app, &token, bearer, &grant).await {
                Ok(()) => result,
                Err(err) => Err(err),
            };
            crate::mcp::emit_mcp_tool_call_completed(app, result.is_err());
            log_event(
                api,
                &grant.id,
                Some(&connection_id),
                trace,
                "tables.batch_describe",
                started,
                &result,
                retention_days,
            )?;
            result
        }
        Route::Catalog(raw_connection_id) => {
            let _permit = api
                .requests
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            no_body(headers)?;
            let connection_id = path_identifier(raw_connection_id)?.into_owned();
            let params = query_map_full(query, &["q"], &["limit"], &["include_columns"])?;
            integer(&params, "limit", 1, 200)?;
            let search_query = optional_text(&params, "q")?.map(str::to_owned);
            if search_query
                .as_deref()
                .is_some_and(|q| q.chars().count() > 128 || q.chars().any(char::is_control))
            {
                return Err(invalid());
            }
            let include_columns = params
                .get("include_columns")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = params
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100) as usize;
            recheck(app, &token, bearer, &grant).await?;
            let started = Instant::now();
            let execution = token.child_token();
            let _cancel = execution.clone().drop_guard();
            let revoked = app
                .plugin_access
                .call_cancellation(&grant)
                .map_err(|e| access_fault(e.code))?;
            let operation = timeout(
                REQUEST_TIMEOUT,
                crate::plugin_tools::execute_catalog(
                    app,
                    &grant,
                    &connection_id,
                    search_query,
                    include_columns,
                    limit,
                    execution,
                ),
            );
            let result = tokio::select! {
                biased;
                _ = revoked.cancelled() => Err(fault(403, "permission_denied")),
                outcome = operation => match outcome {
                    Ok(value) => value.map_err(tool_fault),
                    Err(_) => Err(fault(504, "operation_timeout")),
                },
            };
            let retention_days = app.config.read().await.settings.audit_retention_days;
            let result = match recheck(app, &token, bearer, &grant).await {
                Ok(()) => result,
                Err(err) => Err(err),
            };
            crate::mcp::emit_mcp_tool_call_completed(app, result.is_err());
            log_event(
                api,
                &grant.id,
                Some(&connection_id),
                trace,
                "catalog.search",
                started,
                &result,
                retention_days,
            )?;
            result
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
            let is_long_poll = matches!(shape, Shape::Receipt | Shape::Lookup)
                && args
                    .get("wait_ms")
                    .and_then(Value::as_u64)
                    .is_some_and(|wait| wait > 0);
            let semaphore = if is_long_poll {
                &api.long_polls
            } else {
                &api.requests
            };
            let _permit = semaphore
                .try_acquire()
                .map_err(|_| fault(429, "capacity_exceeded"))?;
            if let Some((key, value)) = parameter {
                args.insert(key.into(), json!(path_identifier(value)?));
            }
            let log_connection_id = args
                .get("connection_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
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
                _ = revoked.cancelled() => Err(Fault {
                    status: 403,
                    code: "permission_denied",
                    detail: None,
                    database_code: None,
                    unknown: submitted,
                }),
                result = operation => match result {
                    Ok(value) => value.map_err(tool_fault),
                    Err(_) => Err(Fault {
                        status: 504,
                        code: if submitted {
                            "submit_timeout"
                        } else {
                            "operation_timeout"
                        },
                        detail: None,
                        database_code: None,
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
                log_connection_id.as_deref(),
                trace,
                capability,
                started,
                &result,
                retention_days,
            )?;
            result
        }
    }
}

fn tool_fault(error: crate::plugin_tools::ToolError) -> Fault {
    Fault {
        status: error.status,
        code: error.code,
        detail: error.detail,
        database_code: error.database_code,
        unknown: error.outcome_unknown,
    }
}

enum Route<'a> {
    Status,
    Discover,
    Logs,
    BatchDescribe(&'a str),
    Catalog(&'a str),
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

fn parse_batch_tables(data: &Map<String, Value>) -> Result<Vec<(Option<String>, String)>, Fault> {
    fields(data, &["tables"], &[])?;
    let list = data
        .get("tables")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if list.is_empty() || list.len() > 50 {
        return Err(invalid());
    }
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let obj = entry.as_object().ok_or_else(invalid)?;
        fields(obj, &["table"], &["schema"])?;
        let table = identifier(required_text(obj, "table")?)?.to_owned();
        let schema = optional_text(obj, "schema")?
            .map(identifier)
            .transpose()?
            .map(str::to_owned);
        out.push((schema, table));
    }
    Ok(out)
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
    query_map_full(query, strings, integers, &[])
}

fn query_map_full(
    query: Option<&str>,
    strings: &[&str],
    integers: &[&str],
    booleans: &[&str],
) -> Result<Map<String, Value>, Fault> {
    let mut result = Map::new();
    if let Some(query) = query {
        if query.is_empty() {
            return Ok(result);
        }
        if query.len() > 2048 {
            return Err(invalid());
        }
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or_else(invalid)?;
            let value = urlencoding::decode(value).map_err(|_| invalid())?;
            let value = if strings.contains(&key) {
                if value.is_empty() {
                    return Err(invalid());
                }
                json!(value)
            } else if integers.contains(&key)
                && !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_digit())
            {
                json!(value.parse::<u64>().map_err(|_| invalid())?)
            } else if booleans.contains(&key) {
                match value.as_ref() {
                    "true" => json!(true),
                    "false" => json!(false),
                    _ => return Err(invalid()),
                }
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

#[allow(clippy::too_many_arguments)]
fn log_event(
    api: &Api,
    grant: &str,
    connection_id: Option<&str>,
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
    let mut data = json!({
        "timestamp": chrono::Utc::now(),
        "request_id": id,
        "operation": operation,
        "outcome": outcome,
        "duration_ms": started.elapsed().as_millis() as u64
    });
    if let Some(cid) = connection_id {
        data["connection_id"] = json!(cid);
    }
    if let Err(e) = result {
        data["error_code"] = json!(e.code);
    }
    logs.push_back(Log {
        grant: grant.into(),
        connection_id: connection_id.map(str::to_owned),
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
    let query = query_map(query, &["cursor", "connection_id"], &["limit"])?;
    integer(&query, "limit", 1, 100)?;
    let limit = query.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let cursor = optional_text(&query, "cursor")?;
    let connection_filter = optional_text(&query, "connection_id")?
        .map(identifier)
        .transpose()?;
    let mut logs = api
        .logs
        .lock()
        .map_err(|_| fault(503, "audit_unavailable"))?;
    logs.retain(|log| log.at.elapsed() < log_ttl(retention_days));
    let mut own = logs.iter().rev().filter(|entry| {
        entry.grant == grant
            && connection_filter.is_none_or(|cid| entry.connection_id.as_deref() == Some(cid))
    });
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
