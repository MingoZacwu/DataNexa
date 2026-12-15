use std::{sync::Arc, time::Duration};

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    audit::{AuditActor, AuditStatus},
    config::{ConnectionConfig, DbKind},
    db::QueryResult,
    mcp::{call_read_tool_audited, ReadToolOutput},
    plugin_access::PluginGrant,
    state::AppState,
    tool_execution::{acquire_execution_permits, ExecutionFailure},
    write::{valid_idempotency_key, WriteError, WriteRequest},
    write_operations::{WriteOperationStatus, WriteStatus},
};

const LIST: &str = "datanexa_list_connections";
const SCHEMA: &str = "datanexa_get_schema";
const DESCRIBE: &str = "datanexa_describe_table";
const SAMPLE: &str = "datanexa_sample_rows";
const QUERY: &str = "datanexa_execute_readonly_sql";
const EXPLAIN: &str = "datanexa_explain_sql";
const POLICY: &str = "datanexa_policy_check";
const TARGETS: &str = "datanexa_list_write_targets";
const SUBMIT: &str = "datanexa_submit_write";
const STATUS: &str = "datanexa_get_write_status";
const TOOLS: [(&str, &str); 10] = [
    (LIST, "connections.list"),
    (SCHEMA, "schema.read"),
    (DESCRIBE, "tables.describe"),
    (SAMPLE, "rows.sample"),
    (QUERY, "queries.read"),
    (EXPLAIN, "queries.explain"),
    (POLICY, "policy.check"),
    (TARGETS, "writes.targets"),
    (SUBMIT, "writes.submit"),
    (STATUS, "writes.status"),
];

#[derive(Debug)]
pub(crate) struct ToolError {
    pub status: u16,
    pub code: &'static str,
    pub outcome_unknown: bool,
}

fn error(status: u16, code: &'static str) -> ToolError {
    ToolError {
        status,
        code,
        outcome_unknown: false,
    }
}

fn actor(grant: &PluginGrant) -> AuditActor {
    AuditActor {
        token_id: Some(grant.id.clone()),
        authentication_fingerprint: Some(grant.revision.to_string()),
        source: "plugin_api",
        denied_connections: grant.denied_connections.clone(),
        denied_tools: grant.denied_tools.clone(),
    }
}

fn visible(connection: &ConnectionConfig, grant: &PluginGrant) -> bool {
    connection.enabled && !grant.denied_connections.contains(&connection.id)
}

fn operations(connection: &ConnectionConfig, grant: &PluginGrant) -> Vec<&'static str> {
    if !connection.write_enabled
        || connection.write_tables.is_empty()
        || !matches!(
            connection.kind,
            DbKind::Sqlite | DbKind::Mysql | DbKind::Postgres
        )
    {
        return Vec::new();
    }
    ["insert", "update", "delete"]
        .into_iter()
        .filter(|operation| {
            grant
                .write_grants
                .get(&connection.id)
                .is_some_and(|ops| ops.iter().any(|op| op == *operation))
        })
        .collect()
}

fn supports(tool: &str, connection: &ConnectionConfig, grant: &PluginGrant) -> bool {
    match tool {
        SAMPLE | EXPLAIN => connection.kind != DbKind::Jdbc,
        TARGETS | SUBMIT => !operations(connection, grant).is_empty(),
        _ => true,
    }
}

pub(crate) async fn discover(app: &Arc<AppState>, grant: &PluginGrant) -> Vec<&'static str> {
    if !grant.is_active() {
        return Vec::new();
    }
    let config = app.config.read().await;
    TOOLS
        .into_iter()
        .filter_map(|(tool, _)| {
            (!grant.denied_tools.iter().any(|denied| denied == tool)
                && config
                    .tools
                    .iter()
                    .any(|entry| entry.name == tool && entry.enabled)
                && (matches!(tool, LIST | POLICY | STATUS)
                    || config.connections.iter().any(|connection| {
                        visible(connection, grant) && supports(tool, connection, grant)
                    })))
            .then_some(tool)
        })
        .collect()
}

pub(crate) async fn execute(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    tool: &'static str,
    args: Value,
    cancellation: CancellationToken,
    generation: CancellationToken,
) -> Result<(u16, Value), ToolError> {
    if !grant.id.starts_with("plugin:")
        || !app
            .plugin_access
            .get(&grant.id)
            .is_some_and(|current| current.is_active() && current.revision == grant.revision)
    {
        return Err(error(401, "invalid_credential"));
    }
    if !TOOLS.iter().any(|(name, _)| *name == tool) {
        return Err(error(404, "not_found"));
    }
    if app.is_emergency_disabled() {
        return Err(error(503, "emergency"));
    }
    let connection_id = args.get("connection_id").and_then(Value::as_str);
    let (connection, retention_days) = {
        let config = app.config.read().await;
        if grant.denied_tools.iter().any(|denied| denied == tool)
            || !config
                .tools
                .iter()
                .any(|entry| entry.name == tool && entry.enabled)
        {
            return Err(error(403, "permission_denied"));
        }
        // An owned receipt remains discoverable even after the connection is hidden or deleted.
        let connection = if tool != STATUS {
            connection_id
                .map(|id| {
                    config
                        .connections
                        .iter()
                        .find(|connection| connection.id == id && visible(connection, grant))
                        .cloned()
                        .ok_or_else(|| error(404, "not_found"))
                })
                .transpose()?
        } else {
            None
        };
        (connection, config.settings.audit_retention_days)
    };
    if cancellation.is_cancelled() {
        return Err(error(504, "operation_timeout"));
    }
    if matches!(tool, TARGETS | SUBMIT)
        && connection
            .as_ref()
            .is_some_and(|value| value.kind == DbKind::Jdbc)
    {
        return Err(error(422, "unsupported_capability"));
    }
    if !app.audit.is_ready().await {
        return Err(error(503, "audit_unavailable"));
    }
    if tool == STATUS {
        return tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(error(504, "operation_timeout")),
            result = receipt_lookup(app, grant, &args) => result.map(|data| (200, data)),
        };
    }
    if tool == SUBMIT {
        let connection = connection
            .as_ref()
            .ok_or_else(|| error(400, "invalid_request"))?;
        let request: WriteRequest =
            serde_json::from_value(args).map_err(|_| error(400, "invalid_request"))?;
        let operation = request.operation.as_str().to_owned();
        let result = if !operations(connection, grant).contains(&request.operation.as_str()) {
            Err(error(403, "write_denied"))
        } else {
            // Once invoked, admission owns its lifetime independently of the HTTP response.
            app.writes
                .submit_with_replay(
                    app.clone(),
                    grant.id.clone(),
                    request,
                    grant.revision.to_string(),
                    Some(generation),
                )
                .await
                .map(|(status, replay)| (if replay { 200 } else { 202 }, receipt(status)))
                .map_err(write_error)
        };
        if let Err(failure) = &result {
            if !failure.outcome_unknown {
                app.audit
                    .record_write_rejection(
                        actor(grant),
                        Some(connection.id.clone()),
                        Some(connection.name.clone()),
                        Some(operation),
                        None,
                        None,
                        None,
                        failure.code,
                        "A plugin write request was not accepted.",
                        retention_days,
                    )
                    .await
                    .map_err(|_| error(503, "audit_unavailable"))?;
            }
        }
        return result;
    }
    let permits = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(error(504, "operation_timeout")),
        result = acquire_execution_permits(app, connection_id) => result.map_err(|failure| match failure {
            ExecutionFailure::GlobalClosed | ExecutionFailure::ConnectionClosed => error(503, "unavailable"),
            _ => error(429, "capacity_exceeded"),
        })?,
    };
    let data = if tool == TARGETS {
        let connection = connection
            .as_ref()
            .ok_or_else(|| error(400, "invalid_request"))?;
        let started = std::time::Instant::now();
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(error(504, "operation_timeout")),
            result = tokio::time::timeout(Duration::from_millis(connection.query_timeout_ms), targets(app, grant, connection, &args)) => {
                result.unwrap_or_else(|_| Err(error(504, "operation_timeout")))
            },
        };
        let status = match &result {
            Ok(_) => AuditStatus::Allowed,
            Err(failure) if failure.status == 504 => AuditStatus::Timeout,
            Err(failure) if failure.status == 403 => AuditStatus::Denied,
            Err(_) => AuditStatus::Error,
        };
        app.audit
            .record_with_actor(
                actor(grant),
                Some(connection.id.clone()),
                Some(connection.name.clone()),
                tool,
                status,
                result
                    .as_ref()
                    .err()
                    .map(|failure| failure.code.to_string()),
                Some(started.elapsed().as_millis().try_into().unwrap_or(u64::MAX)),
                None,
                None,
                retention_days,
            )
            .await
            .map_err(|_| error(503, "audit_unavailable"))?;
        result?
    } else {
        let outcome = call_read_tool_audited(
            app.clone(),
            actor(grant),
            json!({"name": tool, "arguments": args}),
            cancellation.clone(),
        )
        .await
        .map_err(|failure| {
            if failure
                .to_string()
                .starts_with("audit storage unavailable:")
            {
                error(503, "audit_unavailable")
            } else if cancellation.is_cancelled()
                || failure
                    .chain()
                    .any(|source| source.is::<tokio::time::error::Elapsed>())
            {
                error(504, "operation_timeout")
            } else {
                error(422, "operation_failed")
            }
        })?;
        project_read(app, grant, outcome.output).await?
    };
    drop(permits);
    Ok((200, data))
}

async fn project_read(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    output: ReadToolOutput,
) -> Result<Value, ToolError> {
    Ok(match output {
        ReadToolOutput::Connections(connections) => {
            let config = app.config.read().await;
            let connections = connections.into_iter().filter_map(|entry| {
                let connection = config.connections.iter().find(|c| c.id == entry.id && visible(c, grant))?;
                let capabilities: Vec<_> = TOOLS.into_iter().filter_map(|(tool, capability)| {
                    (config.tools.iter().any(|entry| entry.name == tool && entry.enabled)
                        && !grant.denied_tools.iter().any(|denied| denied == tool)
                        && supports(tool, connection, grant)).then_some(capability)
                }).collect();
                Some(json!({"id": entry.id, "name": entry.name, "type": entry.kind,
                    "max_rows": entry.max_rows, "query_timeout_ms": entry.query_timeout_ms,
                    "max_result_bytes": entry.max_result_bytes, "effective_capabilities": capabilities}))
            }).collect::<Vec<_>>();
            json!({"connections": connections})
        }
        ReadToolOutput::Schema(tables) => json!({"schema": tables.into_iter().map(|table| {
            let mut data = json!({"name": table.name, "table_type": table.table_type});
            if let Some(schema) = table.schema { data["schema"] = json!(schema); }
            data
        }).collect::<Vec<_>>() }),
        ReadToolOutput::Columns(columns) => {
            json!({"columns": columns.into_iter().map(|column| json!({
            "name": column.name, "data_type": column.data_type, "nullable": column.nullable, "primary_key": column.primary_key
        })).collect::<Vec<_>>() })
        }
        ReadToolOutput::SampleRows(result) => query_result(result),
        ReadToolOutput::ReadonlySql(policy, result)
        | ReadToolOutput::ExplainSql(policy, result) => {
            json!({"policy": policy_result(policy.allowed), "result": result.map(query_result)})
        }
        ReadToolOutput::PolicyCheck(policy) => json!({"policy": policy_result(policy.allowed)}),
        ReadToolOutput::Unsupported { .. } => return Err(error(422, "unsupported_capability")),
    })
}

fn policy_result(allowed: bool) -> Value {
    json!({"allowed": allowed, "reason": if allowed { "Read-only policy permits this query." } else { "Read-only policy rejected this query." }})
}

fn query_result(result: QueryResult) -> Value {
    let reason = result
        .truncated
        .then(|| match result.truncation_reason.as_deref() {
            Some("rows" | "row_limit") => "row_limit",
            Some("bytes" | "result_size") => "result_size",
            Some("cells" | "cell_size") => "cell_size",
            _ => "other",
        });
    let cells = result
        .truncated_cells
        .into_iter()
        .filter(|_| result.truncated)
        .map(|cell| {
            json!({
                "row_index": cell.row_index, "column": cell.column,
                "original_length": cell.original_length, "returned_length": cell.returned_length,
            })
        })
        .collect::<Vec<_>>();
    json!({"columns": result.columns, "row_count": result.rows.len(), "rows": result.rows,
        "truncated": result.truncated, "truncation_reason": reason, "truncated_cells": cells,
        "returned_bytes": result.returned_bytes, "elapsed_ms": result.elapsed_ms})
}

async fn targets(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    connection: &ConnectionConfig,
    args: &Value,
) -> Result<Value, ToolError> {
    use crate::write_catalog::{inspect_target, resolve_allowed, resolve_saved};
    let operations = operations(connection, grant);
    if operations.is_empty() {
        return Err(error(403, "write_denied"));
    }
    if let Some(id) = args.get("target_id").and_then(Value::as_str) {
        let (schema, table) = resolve_allowed(&app.db, connection, &app.vault, Some(id), "", "")
            .await
            .map_err(write_error)?;
        let detail = inspect_target(connection, &app.vault, &schema, &table)
            .await
            .map_err(write_error)?;
        let mut target = json!({"target_id": detail.target.target_id, "schema": detail.target.schema,
            "table": detail.target.table, "operations": detail.target.operations.iter().filter(|op| operations.contains(&op.as_str())).collect::<Vec<_>>() });
        if let Some(code) = detail.target.reason_code.filter(|code| safe_detail(code)) {
            target["reason_code"] = json!(code);
        }
        let columns = detail.columns.into_iter().map(|c| json!({"name": c.name, "data_type": c.data_type,
            "nullable": c.nullable, "primary_key": c.primary_key, "generated": c.generated, "auto_increment": c.auto_increment,
            "has_default": c.has_default, "insertable": c.insertable, "updatable": c.updatable})).collect::<Vec<_>>();
        let warnings = detail
            .warnings
            .into_iter()
            .filter(|code| safe_detail(code))
            .collect::<Vec<_>>();
        return Ok(
            json!({"connection_id": connection.id, "capability": {"target": target, "columns": columns, "warnings": warnings}}),
        );
    }
    let resolved = resolve_saved(&app.db, connection, &app.vault).await;
    let targets = resolved
        .targets
        .into_iter()
        .filter_map(|t| {
            Some(json!({"target_id": t.target_id?, "schema": t.schema, "table": t.table}))
        })
        .collect::<Vec<_>>();
    let unresolved = resolved.unresolved.into_iter().map(|t| json!({"schema": t.schema, "table": t.table,
        "reason_code": if safe_detail(&t.reason_code) { t.reason_code.as_str() } else { "unresolved" }})).collect::<Vec<_>>();
    Ok(
        json!({"connection_id": connection.id, "operations": operations, "targets": targets,
        "unresolved": unresolved, "requires_approval": true}),
    )
}

fn safe_detail(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code.as_bytes()[0].is_ascii_lowercase()
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

async fn receipt_lookup(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    args: &Value,
) -> Result<Value, ToolError> {
    let field = |key| args.get(key).and_then(Value::as_str);
    let status = match (
        field("request_id"),
        field("connection_id"),
        field("idempotency_key"),
    ) {
        (Some(id), None, None) if !id.is_empty() && id.len() <= 128 => {
            app.writes.get_status(&grant.id, id).await
        }
        (None, Some(connection), Some(key))
            if !connection.is_empty() && connection.len() <= 128 && valid_idempotency_key(key) =>
        {
            app.writes
                .get_status_by_idempotency_key(&grant.id, connection, key)
                .await
        }
        _ => return Err(error(400, "invalid_request")),
    }
    .map_err(write_error)?;
    let wait_ms = args
        .get("wait_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(10000);
    let status = if wait_ms > 0 && !status.status.is_terminal() {
        app.writes
            .wait_for_terminal(&status.request_id, Duration::from_millis(wait_ms))
            .await
            .map_err(write_error)?
    } else {
        status
    };
    Ok(receipt(status))
}

fn receipt(status: WriteStatus) -> Value {
    use WriteOperationStatus::*;
    let mut data = json!({"request_id": status.request_id, "connection_id": status.connection_id,
        "operation": status.operation.as_str(), "schema": status.schema, "table": status.table,
        "status": status.status, "created_at": status.created_at, "updated_at": status.updated_at,
        "expires_at": status.expires_at, "revision": status.revision, "outcome_unknown": status.status == Unknown });
    if let Some(rows) = status.affected_rows {
        data["affected_rows"] = json!(rows);
    }
    let reason = match (status.status, status.error_code.as_deref()) {
        (Unknown, _) => Some("outcome_unknown"),
        (_, Some("journal_error" | "write_unavailable")) => Some("journal_unavailable"),
        (Expired, _) => Some("write_expired"),
        (Rejected, _) => Some("write_rejected"),
        (_, Some("write_disabled" | "write_denied" | "permission_denied")) => {
            Some("permission_changed")
        }
        (_, Some("configuration_changed")) => Some("configuration_changed"),
        (_, Some("target_changed" | "target_not_found")) => Some("target_changed"),
        (Cancelled, _) => Some("write_cancelled"),
        (RolledBack | Failed, _) => Some("execution_failed"),
        (_, None) => None,
        _ => Some("execution_failed"),
    };
    if let Some(reason) = reason {
        data["error_code"] = json!(reason);
    }
    if let Some(message) = status.error_message {
        data["error_message"] = json!(message);
    }
    data
}

fn write_error(failure: WriteError) -> ToolError {
    let (status, code) = match failure.code.as_str() {
        "write_not_found" | "target_not_found" | "table_not_allowed" => (404, "not_found"),
        "write_denied" | "write_disabled" | "permission_denied" => (403, "write_denied"),
        "idempotency_conflict" => (409, "idempotency_conflict"),
        "pending_limit" => (429, "pending_limit"),
        "approval_busy" => (429, "approval_busy"),
        "capacity_exceeded" => (429, "capacity_exceeded"),
        "submit_timeout" => (504, "submit_timeout"),
        "prepare_timeout" | "timeout" => (504, "operation_timeout"),
        "audit_unavailable" => (503, "audit_unavailable"),
        "journal_error" | "write_unavailable" => (503, "journal_unavailable"),
        "authorization_unavailable"
        | "configuration_busy"
        | "write_draining"
        | "write_cancelled"
        | "internal_error" => (503, "unavailable"),
        "request_too_large" => (413, "request_too_large"),
        "unsupported_engine" => (422, "unsupported_capability"),
        _ => (422, "invalid_write"),
    };
    ToolError {
        status,
        code,
        outcome_unknown: failure.outcome_unknown,
    }
}
