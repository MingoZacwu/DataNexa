use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

use crate::state::AppState;

#[derive(Debug)]
pub(crate) enum ExecutionFailure {
    GlobalTimeout,
    GlobalClosed,
    ConnectionReconfiguring,
    ConnectionTimeout,
    ConnectionClosed,
}

type ConnectionConcurrency = Arc<Mutex<HashMap<String, (u32, Arc<Semaphore>)>>>;

pub(crate) struct ExecutionLimits {
    tool_concurrency: Arc<Semaphore>,
    connection_concurrency: ConnectionConcurrency,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            tool_concurrency: Arc::new(Semaphore::new(TOOL_CONCURRENCY_LIMIT)),
            connection_concurrency: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

pub(crate) struct ExecutionPermits {
    _global: OwnedSemaphorePermit,
    _connection: Option<OwnedSemaphorePermit>,
}

impl ExecutionLimits {
    async fn acquire(
        &self,
        connection: Option<(String, u32)>,
    ) -> Result<ExecutionPermits, ExecutionFailure> {
        let global = tokio::time::timeout(
            TOOL_CONCURRENCY_WAIT,
            self.tool_concurrency.clone().acquire_owned(),
        )
        .await
        .map_err(|_| ExecutionFailure::GlobalTimeout)?
        .map_err(|_| ExecutionFailure::GlobalClosed)?;
        let connection = if let Some((connection_id, max_connections)) = connection {
            let max_connections = max_connections.clamp(1, 3);
            let semaphore = {
                let mut limits = self.connection_concurrency.lock().await;
                let entry = limits.entry(connection_id).or_insert_with(|| {
                    (
                        max_connections,
                        Arc::new(Semaphore::new(max_connections as usize)),
                    )
                });
                // Never replace an in-use semaphore: existing reads and writes
                // must continue sharing the same execution budget.
                if entry.0 != max_connections {
                    if entry.1.available_permits() != entry.0 as usize
                        || Arc::strong_count(&entry.1) != 1
                    {
                        return Err(ExecutionFailure::ConnectionReconfiguring);
                    }
                    *entry = (
                        max_connections,
                        Arc::new(Semaphore::new(max_connections as usize)),
                    );
                }
                entry.1.clone()
            };
            Some(
                tokio::time::timeout(TOOL_CONCURRENCY_WAIT, semaphore.acquire_owned())
                    .await
                    .map_err(|_| ExecutionFailure::ConnectionTimeout)?
                    .map_err(|_| ExecutionFailure::ConnectionClosed)?,
            )
        } else {
            None
        };
        Ok(ExecutionPermits {
            _global: global,
            _connection: connection,
        })
    }
}

pub(crate) async fn acquire_execution_permits(
    app: &Arc<AppState>,
    connection_id: Option<&str>,
) -> Result<ExecutionPermits, ExecutionFailure> {
    let connection = if let Some(connection_id) = connection_id {
        app.config
            .read()
            .await
            .connections
            .iter()
            .find(|connection| connection.id == connection_id)
            .map(|connection| (connection.id.clone(), connection.max_connections))
    } else {
        None
    };
    app.execution_limits.acquire(connection).await
}

const TOOL_CONCURRENCY_LIMIT: usize = 8;
const TOOL_CONCURRENCY_WAIT: Duration = Duration::from_secs(2);
