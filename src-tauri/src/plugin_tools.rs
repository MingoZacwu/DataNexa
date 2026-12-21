use std::{sync::Arc, time::Duration};

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    audit::{AuditActor, AuditStatus},
    commands::database_error_summary,
    config::{ConnectionConfig, DbKind},
    db::{CatalogResult, DescribedTable, QueryResult},
    i18n::backend_text,
    mcp::{call_read_tool_audited, ReadToolOutput},
    plugin_access::PluginGrant,
    policy::PolicyCheckResult,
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
    pub detail: Option<String>,
    pub database_code: Option<String>,
    pub outcome_unknown: bool,
}

fn error(status: u16, code: &'static str) -> ToolError {
    ToolError {
        status,
        code,
        detail: None,
        database_code: None,
        outcome_unknown: false,
    }
}

fn error_with_detail(
    status: u16,
    code: &'static str,
    detail: Option<String>,
    database_code: Option<String>,
) -> ToolError {
    ToolError {
        status,
        code,
        detail,
        database_code,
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

fn tool_allowed_for_grant(config: &crate::config::AppConfig, grant: &PluginGrant, tool: &str) -> bool {
    !grant.denied_tools.iter().any(|denied| denied == tool)
        && config
            .tools
            .iter()
            .any(|entry| entry.name == tool && entry.enabled)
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
            (tool_allowed_for_grant(&config, grant, tool)
                && (matches!(tool, LIST | POLICY | STATUS)
                    || config.connections.iter().any(|connection| {
                        visible(connection, grant) && supports(tool, connection, grant)
                    })))
            .then_some(tool)
        })
        .collect()
}

fn validate_active_grant(app: &Arc<AppState>, grant: &PluginGrant) -> Result<(), ToolError> {
    if !grant.id.starts_with("plugin:") {
        return Err(error(401, "invalid_credential"));
    }
    let Some(current) = app.plugin_access.get(&grant.id) else {
        return Err(error(401, "invalid_credential"));
    };
    if current.status == "paused" && current.expires_at > chrono::Utc::now() {
        return Err(error(403, "grant_paused"));
    }
    if !current.is_active() || current.revision != grant.revision {
        return Err(error(401, "invalid_credential"));
    }
    if app.is_emergency_disabled() {
        return Err(error(503, "emergency"));
    }
    Ok(())
}

pub(crate) async fn execute(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    tool: &'static str,
    args: Value,
    cancellation: CancellationToken,
    generation: CancellationToken,
) -> Result<(u16, Value), ToolError> {
    validate_active_grant(app, grant)?;
    if !TOOLS.iter().any(|(name, _)| *name == tool) {
        return Err(error(404, "not_found"));
    }
    let connection_id = args.get("connection_id").and_then(Value::as_str);
    let (connection, retention_days, redact_errors) = {
        let config = app.config.read().await;
        if !tool_allowed_for_grant(&config, grant, tool) {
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
        (
            connection,
            config.settings.audit_retention_days,
            config.settings.audit_redact_sql_literals,
        )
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
                if failure.status == 403 {
                    crate::circuit_breaker::evaluate(app.clone(), grant.id.clone()).await;
                }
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
    let started = std::time::Instant::now();
    let data = if tool == TARGETS {
        let connection = connection
            .as_ref()
            .ok_or_else(|| error(400, "invalid_request"))?;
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
                status.clone(),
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
        if matches!(status, AuditStatus::Denied) {
            crate::circuit_breaker::evaluate(app.clone(), grant.id.clone()).await;
        }
        result?
    } else {
        let outcome = call_read_tool_audited(
            app.clone(),
            actor(grant),
            json!({"name": tool, "arguments": args}),
            cancellation.clone(),
        )
        .await
        .map_err(|failure| map_read_failure(tool, started, failure, &cancellation, redact_errors))?;
        project_read(app, grant, outcome.output).await?
    };
    drop(permits);
    Ok((200, data))
}

pub(crate) async fn execute_batch_describe(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    connection_id: &str,
    targets: Vec<(Option<String>, String)>,
    cancellation: CancellationToken,
) -> Result<(u16, Value), ToolError> {
    validate_active_grant(app, grant)?;
    let (connection, retention_days, redact_errors) = {
        let config = app.config.read().await;
        if !tool_allowed_for_grant(&config, grant, DESCRIBE) {
            return Err(error(403, "permission_denied"));
        }
        let connection = config
            .connections
            .iter()
            .find(|c| c.id == connection_id && visible(c, grant))
            .cloned()
            .ok_or_else(|| error(404, "not_found"))?;
        (
            connection,
            config.settings.audit_retention_days,
            config.settings.audit_redact_sql_literals,
        )
    };
    if !app.audit.is_ready().await {
        return Err(error(503, "audit_unavailable"));
    }
    let permits = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(error(504, "operation_timeout")),
        result = acquire_execution_permits(app, Some(connection_id)) => result.map_err(|failure| match failure {
            ExecutionFailure::GlobalClosed | ExecutionFailure::ConnectionClosed => error(503, "unavailable"),
            _ => error(429, "capacity_exceeded"),
        })?,
    };
    let started = std::time::Instant::now();
    let text = backend_text("en");
    let query_result: anyhow::Result<Vec<DescribedTable>> = tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(anyhow::anyhow!("MCP request cancelled; database session closed")),
        result = async {
            if connection.kind == DbKind::Jdbc {
                app.jdbc.describe_tables_batch(&connection, &app.vault, &targets).await
            } else {
                app.db.describe_tables_batch(&connection, &app.vault, &targets, &text).await
            }
        } => result,
    };
    drop(permits);
    record_metadata_audit(
        app,
        grant,
        &connection,
        DESCRIBE,
        started,
        &query_result,
        retention_days,
        redact_errors,
    )
    .await?;
    let described = query_result
        .map_err(|failure| map_read_failure(DESCRIBE, started, failure, &cancellation, redact_errors))?;
    let items: Vec<Value> = described
        .into_iter()
        .map(|entry| {
            let mut item = json!({
                "table": entry.table,
                "status": entry.status,
                "columns": entry.columns.into_iter().map(|c| json!({
                    "name": c.name,
                    "data_type": c.data_type,
                    "nullable": c.nullable,
                    "primary_key": c.primary_key,
                })).collect::<Vec<_>>(),
            });
            if let Some(schema) = entry.schema {
                item["schema"] = json!(schema);
            }
            item
        })
        .collect();
    Ok((200, json!({"tables": items})))
}

pub(crate) async fn execute_catalog(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    connection_id: &str,
    query: Option<String>,
    include_columns: bool,
    limit: usize,
    cancellation: CancellationToken,
) -> Result<(u16, Value), ToolError> {
    validate_active_grant(app, grant)?;
    let (connection, retention_days, redact_errors) = {
        let config = app.config.read().await;
        if !tool_allowed_for_grant(&config, grant, SCHEMA)
            || (include_columns && !tool_allowed_for_grant(&config, grant, DESCRIBE))
        {
            return Err(error(403, "permission_denied"));
        }
        let connection = config
            .connections
            .iter()
            .find(|c| c.id == connection_id && visible(c, grant))
            .cloned()
            .ok_or_else(|| error(404, "not_found"))?;
        (
            connection,
            config.settings.audit_retention_days,
            config.settings.audit_redact_sql_literals,
        )
    };
    if !app.audit.is_ready().await {
        return Err(error(503, "audit_unavailable"));
    }
    let permits = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(error(504, "operation_timeout")),
        result = acquire_execution_permits(app, Some(connection_id)) => result.map_err(|failure| match failure {
            ExecutionFailure::GlobalClosed | ExecutionFailure::ConnectionClosed => error(503, "unavailable"),
            _ => error(429, "capacity_exceeded"),
        })?,
    };
    let started = std::time::Instant::now();
    let text = backend_text("en");
    let query_result: anyhow::Result<CatalogResult> = tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(anyhow::anyhow!("MCP request cancelled; database session closed")),
        result = async {
            if connection.kind == DbKind::Jdbc {
                app.jdbc.search_catalog(&connection, &app.vault, query.as_deref(), include_columns, limit).await
            } else {
                app.db.search_catalog(&connection, &app.vault, query.as_deref(), include_columns, limit, &text).await
            }
        } => result,
    };
    drop(permits);
    let audited_tool = if include_columns { DESCRIBE } else { SCHEMA };
    record_metadata_audit(
        app,
        grant,
        &connection,
        audited_tool,
        started,
        &query_result,
        retention_days,
        redact_errors,
    )
    .await?;
    let catalog = query_result.map_err(|failure| {
        map_read_failure(audited_tool, started, failure, &cancellation, redact_errors)
    })?;
    let tables: Vec<Value> = catalog
        .tables
        .into_iter()
        .map(|table| {
            let mut item = json!({
                "name": table.name,
                "table_type": table.table_type,
            });
            if let Some(schema) = table.schema {
                item["schema"] = json!(schema);
            }
            if let Some(columns) = table.columns {
                item["columns"] = json!(columns
                    .into_iter()
                    .map(|c| json!({
                        "name": c.name,
                        "data_type": c.data_type,
                        "nullable": c.nullable,
                        "primary_key": c.primary_key,
                    }))
                    .collect::<Vec<_>>());
            }
            item
        })
        .collect();
    Ok((200, json!({"tables": tables, "truncated": catalog.truncated})))
}

async fn record_metadata_audit<T>(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    connection: &ConnectionConfig,
    tool: &str,
    started: std::time::Instant,
    result: &anyhow::Result<T>,
    retention_days: u32,
    redact_errors: bool,
) -> Result<(), ToolError> {
    let (status, error_text) = match result {
        Ok(_) => (AuditStatus::Allowed, None),
        Err(err)
            if err
                .chain()
                .any(|source| source.is::<tokio::time::error::Elapsed>()) =>
        {
            (
                AuditStatus::Timeout,
                Some(database_error_summary(err, redact_errors)),
            )
        }
        Err(err) => (
            AuditStatus::Error,
            Some(database_error_summary(err, redact_errors)),
        ),
    };
    app.audit
        .record_with_actor(
            actor(grant),
            Some(connection.id.clone()),
            Some(connection.name.clone()),
            tool,
            status,
            error_text,
            Some(started.elapsed().as_millis().try_into().unwrap_or(u64::MAX)),
            None,
            None,
            retention_days,
        )
        .await
        .map_err(|_| error(503, "audit_unavailable"))
}

fn extract_database_code(error: &anyhow::Error) -> Option<String> {
    for source in error.chain() {
        if let Some(sqlx::Error::Database(database)) = source.downcast_ref::<sqlx::Error>() {
            if let Some(code) = database.code().filter(|code| {
                !code.is_empty()
                    && code.len() <= 16
                    && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) {
                return Some(code.into_owned());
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
            return Some(code.to_string());
        }
    }
    None
}

fn map_read_failure(
    tool: &str,
    started: std::time::Instant,
    failure: anyhow::Error,
    cancellation: &CancellationToken,
    redact_errors: bool,
) -> ToolError {
    if failure
        .to_string()
        .starts_with("audit storage unavailable:")
    {
        return error(503, "audit_unavailable");
    }
    if cancellation.is_cancelled()
        || failure
            .chain()
            .any(|source| source.is::<tokio::time::error::Elapsed>())
    {
        return error(504, "operation_timeout");
    }
    for source in failure.chain() {
        if let Some(missing) = source.downcast_ref::<crate::db::TableNotFoundError>() {
            return error_with_detail(404, "not_found", Some(missing.to_string()), None);
        }
        if let Some(jdbc) = source.downcast_ref::<crate::jdbc::SidecarError>() {
            if jdbc.code == "table_not_found" {
                return error_with_detail(
                    404,
                    "not_found",
                    Some("Requested table was not found.".into()),
                    Some("table_not_found".into()),
                );
            }
        }
    }
    crate::debug_log::error(
        "plugin_tool",
        format_args!(
            "tool call failed (tool={tool}, elapsed={}ms, error={})",
            started.elapsed().as_millis(),
            database_error_summary(&failure, true)
        ),
    );
    let summary = database_error_summary(&failure, redact_errors);
    let db_code = extract_database_code(&failure);
    error_with_detail(422, "operation_failed", Some(summary), db_code)
}

async fn project_read(
    app: &Arc<AppState>,
    grant: &PluginGrant,
    output: ReadToolOutput,
) -> Result<Value, ToolError> {
    Ok(match output {
        ReadToolOutput::Connections(connections) => {
            let config = app.config.read().await;
            let connections = connections
                .into_iter()
                .filter_map(|entry| {
                    let connection = config
                        .connections
                        .iter()
                        .find(|c| c.id == entry.id && visible(c, grant))?;
                    let mut capabilities: Vec<&'static str> = TOOLS
                        .into_iter()
                        .filter_map(|(tool, capability)| {
                            (tool_allowed_for_grant(&config, grant, tool)
                                && supports(tool, connection, grant))
                            .then_some(capability)
                        })
                        .collect();
                    if capabilities.contains(&"schema.read") {
                        capabilities.push("catalog.search");
                    }
                    if capabilities.contains(&"tables.describe") {
                        capabilities.push("tables.batch_describe");
                    }
                    Some(json!({
                        "id": entry.id,
                        "name": entry.name,
                        "type": entry.kind,
                        "max_rows": entry.max_rows,
                        "query_timeout_ms": entry.query_timeout_ms,
                        "max_result_bytes": entry.max_result_bytes,
                        "effective_capabilities": capabilities
                    }))
                })
                .collect::<Vec<_>>();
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
            json!({"policy": policy_result(&policy), "result": result.map(query_result)})
        }
        ReadToolOutput::PolicyCheck(policy) => json!({"policy": policy_result(&policy)}),
        ReadToolOutput::Unsupported { .. } => return Err(error(422, "unsupported_capability")),
    })
}

fn policy_result(policy: &PolicyCheckResult) -> Value {
    let reason = if policy.allowed {
        "Read-only policy permits this query."
    } else {
        match policy.reason_code {
            Some("empty_statement") => "SQL statement must not be empty.",
            Some("parse_error") => "SQL statement could not be parsed safely.",
            Some("multiple_statements") => "Only a single SQL statement is permitted.",
            Some("destructive") => {
                "Locking clauses, write clauses, SELECT INTO, and EXPLAIN ANALYZE are not permitted."
            }
            Some("side_effect") => {
                "Functions with side effects or external I/O are not permitted."
            }
            Some("select_only") => "Only read-only SELECT or EXPLAIN queries are permitted.",
            Some("unbounded_after_rewrite") => {
                "Query outer row limit could not be statically bounded."
            }
            _ => "Read-only policy rejected this query.",
        }
    };
    let mut data = json!({
        "allowed": policy.allowed,
        "reason": reason,
    });
    if let Some(code) = policy.reason_code {
        data["reason_code"] = json!(code);
    }
    if policy.allowed {
        if let Some(kind) = policy.statement_kind {
            data["statement_kind"] = json!(kind);
        }
        let tables: Vec<Value> = policy
            .referenced_tables
            .iter()
            .map(|table| {
                let mut item = json!({"name": table.name});
                if let Some(schema) = &table.schema {
                    item["schema"] = json!(schema);
                }
                item
            })
            .collect();
        data["referenced_tables"] = json!(tables);
        data["limit_injected"] = json!(policy.limit_injected);
        if let Some(max_rows) = policy.effective_max_rows {
            data["effective_max_rows"] = json!(max_rows);
        }
    }
    data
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

fn receipt_next_action(status: WriteOperationStatus) -> Value {
    use WriteOperationStatus::*;
    let (kind, wait_ms, poll_after_ms, message) = match status {
        Pending => (
            "await_user_approval",
            Some(5000_u64),
            Some(2000_u64),
            "Ask the user to approve this write in DataNexa, then poll the receipt or subscribe to /v1/events.",
        ),
        Executing | Committing => (
            "wait",
            Some(5000_u64),
            Some(2000_u64),
            "Do not resubmit. Poll the receipt or wait on /v1/events until the status is terminal.",
        ),
        Committed => (
            "proceed",
            None,
            None,
            "The write committed. Continue with the next step.",
        ),
        RolledBack => (
            "revise",
            None,
            None,
            "The transaction rolled back. Inspect error_message; a new attempt requires a new idempotency_key.",
        ),
        Rejected => (
            "stop",
            None,
            None,
            "The user rejected this write. Do not reuse this idempotency_key.",
        ),
        Expired => (
            "stop",
            None,
            None,
            "The approval window expired. Do not reuse this idempotency_key.",
        ),
        Cancelled => (
            "stop",
            None,
            None,
            "The request was cancelled. Do not reuse this idempotency_key.",
        ),
        Failed => (
            "inspect_error",
            None,
            None,
            "Inspect error_code and error_message; retry with a new idempotency_key only if safe.",
        ),
        Unknown => (
            "manual_reconcile",
            None,
            None,
            "Verify the database outcome manually; do not retry automatically.",
        ),
    };
    let mut action = json!({
        "type": kind,
        "message": message,
    });
    if let Some(wait) = wait_ms {
        action["wait_ms"] = json!(wait);
    }
    if let Some(poll) = poll_after_ms {
        action["poll_after_ms"] = json!(poll);
    }
    action
}

pub(crate) fn receipt(status: WriteStatus) -> Value {
    use WriteOperationStatus::*;
    let action = receipt_next_action(status.status);
    let mut data = json!({
        "request_id": status.request_id,
        "connection_id": status.connection_id,
        "operation": status.operation.as_str(),
        "schema": status.schema,
        "table": status.table,
        "status": status.status,
        "created_at": status.created_at,
        "updated_at": status.updated_at,
        "expires_at": status.expires_at,
        "revision": status.revision,
        "outcome_unknown": status.status == Unknown,
        "next_action": action,
    });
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
    let detail = (!failure.message.is_empty()).then_some(failure.message);
    ToolError {
        status,
        code,
        detail,
        database_code: None,
        outcome_unknown: failure.outcome_unknown,
    }
}
