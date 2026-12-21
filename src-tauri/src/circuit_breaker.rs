use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;

use crate::audit::{AuditActor, AuditStatus};
use crate::i18n::backend_text;
use crate::state::AppState;

pub const CIRCUIT_BREAKER_TOOL: &str = "system.auto_circuit_breaker";

/// Best-effort circuit breaker evaluation. Failures never affect the tool-call
/// result; they are recorded in the debug log only.
pub async fn evaluate(app: Arc<AppState>, token_id: String) {
    if let Err(error) = evaluate_inner(app, token_id).await {
        crate::debug_log::warn(
            "circuit_breaker",
            format_args!("circuit breaker evaluation failed: {error}"),
        );
    }
}

async fn evaluate_inner(app: Arc<AppState>, token_id: String) -> anyhow::Result<()> {
    let (breaker_enabled, require_token, window_minutes, threshold, language, retention_days) = {
        let config = app.config.read().await;
        (
            config.settings.auto_circuit_breaker,
            config.server.require_token,
            config.settings.auto_circuit_breaker_window_minutes,
            config.settings.auto_circuit_breaker_threshold,
            config.settings.language.clone(),
            config.settings.audit_retention_days,
        )
    };
    let is_plugin = token_id.starts_with("plugin:");
    // The breaker only applies when bearer authentication is active for MCP
    // tokens; plugin grants are always authenticated.
    if !breaker_enabled || (!is_plugin && !require_token) {
        return Ok(());
    }
    let cutoff = (Utc::now() - chrono::Duration::minutes(window_minutes as i64)).timestamp_millis();
    let count = app
        .audit
        .count_token_denials(&token_id, CIRCUIT_BREAKER_TOOL, cutoff)
        .await?;
    if count < threshold as u64 {
        return Ok(());
    }
    // Revoke pending writes before waiting for the commit barrier.
    app.writes
        .invalidate_token(&token_id)
        .await
        .map_err(|error| anyhow::anyhow!(error.message))?;
    let transaction = app.config_transaction.write().await;
    app.writes
        .invalidate_token(&token_id)
        .await
        .map_err(|error| anyhow::anyhow!(error.message))?;
    // Only the request that performs the active -> paused/disabled transition
    // records the breaker audit event; concurrent requests are skipped.
    let tripped = if is_plugin {
        app.plugin_access
            .pause_if_active(&token_id)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
    } else {
        app.access.disable_if_enabled(&token_id).await?
    };
    if !tripped {
        return Ok(());
    }
    drop(transaction);
    let started = Instant::now();
    let reason =
        backend_text(&language).circuit_breaker_reason(is_plugin, window_minutes, threshold, count);
    crate::debug_log::warn(
        "circuit_breaker",
        format_args!(
            "circuit breaker tripped: {} disabled (denials={count}, window={window_minutes}m, threshold={threshold})",
            if is_plugin { "plugin grant" } else { "token" }
        ),
    );
    let audit_id = app
        .audit
        .record_with_actor_returning_id(
            AuditActor::system_for_token(token_id.clone()),
            None,
            None,
            CIRCUIT_BREAKER_TOOL,
            AuditStatus::Denied,
            Some(reason),
            Some(started.elapsed().as_millis().try_into().unwrap_or(u64::MAX)),
            None,
            None,
            retention_days,
        )
        .await?;
    tauri::async_runtime::spawn(async move {
        crate::security_alert::notify_circuit_breaker(
            app,
            token_id,
            window_minutes,
            threshold,
            count,
            Some(audit_id),
        )
        .await;
    });
    Ok(())
}
