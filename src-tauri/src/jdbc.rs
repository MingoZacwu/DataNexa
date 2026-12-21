use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind,
    System,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::commands::sanitize_error;
use crate::config::{ConfigStore, ConnectionConfig, DbKind};
use crate::db::{ColumnInfo, QueryResult, TableInfo, TruncatedCell};
use crate::jdbc_runtime;
use crate::vault::CredentialVault;

const PROTOCOL_VERSION: u16 = 1;
const MAVEN_CENTRAL: &str = "https://repo.maven.apache.org/maven2/";
const MAX_SIDECAR_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const SIDECAR_START_TIMEOUT: Duration = Duration::from_secs(15);
const MAVEN_INSTALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const JAVA_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_LOCAL_DRIVER_FILES: usize = 256;
const MAX_LOCAL_DRIVER_BYTES: u64 = 1024 * 1024 * 1024;
/// Host process membership changes rarely (WebView helpers, etc.). Rediscover the
/// tree on a slow cadence and only refresh known PIDs on the common path so the
/// 5s UI poll does not rescan every process on the machine.
const HOST_PID_DISCOVERY_TTL: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdbcDriverFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// JDBC connection test outcome: timing plus the driver/server metadata the
/// sidecar already collected. Consumed by the connection-test toast.
#[derive(Debug, Clone, Serialize)]
pub struct JdbcTestReport {
    pub elapsed: Duration,
    pub database_product: String,
    pub database_version: String,
    pub driver_name: String,
    pub driver_version: String,
}

/// Driver capability probe reported by the sidecar. `supported: None` means the
/// probe did not run, not that it failed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SidecarCapability {
    pub supported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SidecarCapabilities {
    #[serde(default)]
    pub read_only: SidecarCapability,
    #[serde(default)]
    pub query_timeout: SidecarCapability,
}

/// Capability knowledge persisted into a driver bundle's manifest after a
/// successful test or query. Mirrors the sidecar probe plus metadata from the
/// connection that produced it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JdbcDriverCapabilities {
    pub read_only: Option<bool>,
    pub query_timeout: Option<bool>,
    pub probed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_product: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdbcDriverBundle {
    pub schema_version: u16,
    pub bundle_id: String,
    pub display_name: String,
    pub maven_coordinate: String,
    pub repository_url: String,
    pub installed_at: String,
    pub driver_classes: Vec<String>,
    pub files: Vec<JdbcDriverFile>,
    pub total_size: u64,
    #[serde(default = "default_driver_source")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<JdbcDriverCapabilities>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JdbcRuntimeStatus {
    pub available: bool,
    pub source: String,
    pub target: String,
    pub java_version: Option<String>,
    pub managed_version: Option<String>,
    pub update_available: Option<String>,
    pub sidecar_available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct JdbcStatus {
    pub runtime: JdbcRuntimeStatus,
    pub drivers: Vec<JdbcDriverBundle>,
}

pub const JDBC_INSTALL_PROGRESS_EVENT: &str = "jdbc://driver-install-progress";

#[derive(Debug, Clone, Serialize)]
pub struct JdbcInstallProgress {
    pub operation: String,
    pub phase: String,
    pub progress: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstallJdbcDriverInput {
    pub display_name: String,
    pub maven_coordinate: String,
    #[serde(default)]
    pub repository_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportJdbcDriverInput {
    pub display_name: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JdbcStorageItem {
    pub id: String,
    pub label: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct JdbcDriverRuntimeInfo {
    pub bundle_id: String,
    pub display_name: String,
    pub status: String,
    pub health: String,
    pub process_count: usize,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

/// Per-process sample for the DataNexa host tree (main process and children).
#[derive(Debug, Clone, Serialize)]
pub struct ProcessUsageInfo {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

/// DataNexa host processes (main process tree minus JDBC sidecars).
#[derive(Debug, Clone, Serialize)]
pub struct AppHostRuntimeInfo {
    pub process_count: usize,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
    pub processes: Vec<ProcessUsageInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JdbcStorageStatus {
    pub storage_root: String,
    pub total_bytes: u64,
    pub items: Vec<JdbcStorageItem>,
    pub runtimes: Vec<JdbcDriverRuntimeInfo>,
    pub host: AppHostRuntimeInfo,
    pub system_memory_bytes: u64,
    pub system_used_memory_bytes: u64,
    pub maven_cache_bytes: u64,
    pub managed_runtime_old_bytes: u64,
}

/// Filesystem half of `JdbcStorageStatus`, produced on a blocking thread.
struct JdbcStorageScan {
    items: Vec<JdbcStorageItem>,
    total_bytes: u64,
    maven_cache_bytes: u64,
    managed_runtime_old_bytes: u64,
    drivers: Vec<JdbcDriverBundle>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JdbcCacheSelection {
    pub maven: bool,
    pub old_runtimes: bool,
    #[serde(default)]
    pub debug_logs: bool,
}

#[derive(Debug, Serialize)]
struct SidecarRequest<'a> {
    protocol_version: u16,
    request_id: String,
    action: &'a str,
    bundle_path: &'a str,
    jdbc_url: &'a str,
    username: &'a str,
    password: &'a str,
    driver_class: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sql: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    schema: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_rows: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_result_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query_timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maven_coordinate: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maven_repository: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maven_local_repository: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maven_output_directory: Option<&'a str>,
}

#[derive(Debug, Default)]
struct SidecarQuery<'a> {
    connection_id: Option<&'a str>,
    sql: Option<&'a str>,
    schema: Option<&'a str>,
    table: Option<&'a str>,
    max_rows: Option<u32>,
    max_result_bytes: Option<usize>,
    query_timeout_ms: Option<u64>,
    maven_coordinate: Option<&'a str>,
    maven_repository: Option<&'a str>,
    maven_local_repository: Option<&'a str>,
    maven_output_directory: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct SidecarResponse {
    protocol_version: u16,
    request_id: String,
    ok: bool,
    #[serde(default)]
    driver_classes: Vec<String>,
    #[serde(default)]
    database_product: String,
    #[serde(default)]
    database_version: String,
    #[serde(default)]
    driver_name: String,
    #[serde(default)]
    driver_version: String,
    #[serde(default)]
    tables: Vec<TableInfo>,
    #[serde(default)]
    columns: Vec<ColumnInfo>,
    #[serde(default)]
    column_names: Vec<String>,
    #[serde(default)]
    rows: Vec<Map<String, Value>>,
    #[serde(default)]
    row_count: usize,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    truncation_reason: Option<String>,
    #[serde(default)]
    truncated_cells: Vec<TruncatedCell>,
    #[serde(default)]
    returned_bytes: usize,
    #[serde(default)]
    artifacts: Vec<SidecarArtifact>,
    #[serde(default)]
    capabilities: Option<SidecarCapabilities>,
    #[serde(default)]
    error: Option<SidecarError>,
}

#[derive(Debug, Deserialize)]
struct SidecarArtifact {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Deserialize, thiserror::Error)]
#[error("JDBC {code}: {message}")]
pub(crate) struct SidecarError {
    pub(crate) code: String,
    message: String,
}

#[derive(Clone)]
pub struct JdbcManager {
    app: Option<AppHandle>,
    sessions: Arc<Mutex<HashMap<String, Arc<JdbcSidecarSession>>>>,
    session_generation: Arc<AtomicU64>,
}

struct JdbcSidecarSession {
    connection_id: String,
    cancellation: CancellationToken,
    bundle_id: String,
    /// Cached from the spawn so the monitoring poll can report the PID without
    /// waiting on `process`, which a running query holds until it responds.
    sidecar_pid: u32,
    started_at: Instant,
    startup_logged: AtomicBool,
    process: Mutex<JdbcSidecarProcess>,
    next_request_id: AtomicU64,
}

#[derive(Debug, Clone, Default)]
struct ProcessStats {
    name: String,
    memory_bytes: u64,
    cpu_percent: f32,
}

struct HostPidCache {
    pids: HashSet<u32>,
    sampled_at: Instant,
}

static PROCESS_SYSTEM: OnceLock<StdMutex<System>> = OnceLock::new();
static HOST_PID_CACHE: StdMutex<Option<HostPidCache>> = StdMutex::new(None);

struct JdbcSidecarProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl JdbcManager {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app: Some(app),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            session_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            app: None,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            session_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn status(&self) -> anyhow::Result<JdbcStatus> {
        Ok(JdbcStatus {
            runtime: self.runtime_status().await,
            drivers: self.list_drivers()?,
        })
    }

    pub async fn install_runtime(&self) -> anyhow::Result<JdbcRuntimeStatus> {
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?;
        jdbc_runtime::install(app).await?;
        Ok(self.runtime_status().await)
    }

    pub async fn remove_runtime(&self) -> anyhow::Result<()> {
        if !self.sessions.lock().await.is_empty() {
            return Err(anyhow::anyhow!(
                "Cannot remove DataNexa Java Runtime while JDBC sessions are running"
            ));
        }
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?;
        jdbc_runtime::remove(app)
    }

    pub async fn check_runtime_update(&self) -> anyhow::Result<Option<String>> {
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?;
        Ok(jdbc_runtime::check_update(app)
            .await?
            .map(|update| update.available_version))
    }

    pub async fn shutdown_sessions(&self) {
        let sessions = {
            let mut sessions = self.sessions.lock().await;
            self.session_generation.fetch_add(1, Ordering::AcqRel);
            std::mem::take(&mut *sessions)
        };
        for session in sessions.values() {
            session.cancellation.cancel();
        }
        for session in sessions.into_values() {
            session.shutdown("database sessions closed").await;
        }
    }

    pub async fn close_connection(&self, connection_id: &str) {
        let mut sessions = self.sessions.lock().await;
        let keys = sessions
            .iter()
            .filter(|(_, session)| session.connection_id == connection_id)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            if let Some(session) = sessions.remove(&key) {
                session.shutdown("connection invalidated").await;
            }
        }
    }

    /// Stop every live sidecar session belonging to one JDBC driver bundle.
    pub async fn stop_driver_sessions(&self, bundle_id: &str) -> anyhow::Result<usize> {
        if !valid_bundle_id(bundle_id) {
            return Err(anyhow::anyhow!("invalid JDBC driver bundle id"));
        }
        let mut sessions = self.sessions.lock().await;
        let keys = sessions
            .iter()
            .filter(|(_, session)| session.bundle_id == bundle_id)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        let mut stopped = 0_usize;
        for key in keys {
            if let Some(session) = sessions.remove(&key) {
                session.shutdown("driver stopped by user").await;
                stopped += 1;
            }
        }
        Ok(stopped)
    }

    fn emit_install_progress(&self, operation: &str, phase: &str, progress: Option<u8>) {
        let Some(app) = &self.app else {
            return;
        };
        if let Err(error) = app.emit(
            JDBC_INSTALL_PROGRESS_EVENT,
            JdbcInstallProgress {
                operation: operation.to_string(),
                phase: phase.to_string(),
                progress,
            },
        ) {
            crate::debug_log::warn(
                "jdbc",
                format_args!("failed to emit JDBC install progress: {error}"),
            );
        }
    }

    pub fn list_drivers(&self) -> anyhow::Result<Vec<JdbcDriverBundle>> {
        let root = self.drivers_root()?;
        fs::create_dir_all(&root)?;
        let mut drivers = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !valid_bundle_id(&name) {
                continue;
            }
            if let Ok(bundle) = read_manifest(&entry.path()) {
                if bundle.bundle_id == name && verify_bundle_cached(&entry.path(), &bundle) {
                    drivers.push(bundle);
                }
            }
        }
        drivers.sort_by(|left, right| right.installed_at.cmp(&left.installed_at));
        Ok(drivers)
    }

    pub async fn install_driver(
        &self,
        input: InstallJdbcDriverInput,
    ) -> anyhow::Result<JdbcDriverBundle> {
        self.emit_install_progress("install", "preparing", Some(0));
        let display_name = validate_display_name(&input.display_name)?;
        let coordinate = input.maven_coordinate.trim();
        if !valid_maven_coordinate(coordinate) {
            return Err(anyhow::anyhow!(
                "Maven coordinate must use groupId:artifactId:version"
            ));
        }
        let repository_url = validate_repository_url(input.repository_url.as_deref())?;

        let root = self.drivers_root()?;
        fs::create_dir_all(&root)?;
        let staging = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(&root)?;
        let jars = staging.path().join("jars");
        fs::create_dir_all(&jars)?;
        let local_repository = self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?
            .path()
            .app_data_dir()?
            .join("maven-repository");
        let local_repository = local_repository.to_string_lossy().to_string();
        let output_directory = jars.to_string_lossy().to_string();
        self.emit_install_progress("install", "downloading", None);
        let resolution = self
            .run_sidecar_once(
                "resolve_maven",
                staging.path(),
                "",
                "",
                "",
                "",
                &SidecarQuery {
                    maven_coordinate: Some(coordinate),
                    maven_repository: Some(&repository_url),
                    maven_local_repository: Some(&local_repository),
                    maven_output_directory: Some(&output_directory),
                    ..SidecarQuery::default()
                },
                MAVEN_INSTALL_TIMEOUT,
            )
            .await?;
        if resolution.artifacts.is_empty() {
            return Err(anyhow::anyhow!(
                "Maven completed without producing JDBC driver JAR files"
            ));
        }
        self.emit_install_progress("install", "verifying", Some(65));
        let mut jar_paths = fs::read_dir(&jars)?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                entry
                    .file_type()
                    .ok()
                    .filter(|kind| kind.is_file())
                    .map(|_| entry.path())
            })
            .filter(|path| {
                path.extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.eq_ignore_ascii_case("jar"))
            })
            .collect::<Vec<_>>();
        jar_paths.sort();
        if jar_paths.is_empty() {
            return Err(anyhow::anyhow!(
                "Maven completed without producing JDBC driver JAR files"
            ));
        }
        let resolved_artifacts = resolution
            .artifacts
            .iter()
            .map(|artifact| (artifact.name.as_str(), artifact))
            .collect::<HashMap<_, _>>();
        if resolved_artifacts.len() != jar_paths.len() {
            return Err(anyhow::anyhow!(
                "Maven resolver returned an unexpected set of JAR files"
            ));
        }
        for path in &jar_paths {
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .ok_or_else(|| anyhow::anyhow!("Maven resolver returned an invalid file name"))?;
            let artifact = resolved_artifacts.get(name).ok_or_else(|| {
                anyhow::anyhow!("Maven resolver output is missing artifact {name}")
            })?;
            let metadata = fs::metadata(path)?;
            if metadata.len() != artifact.size || sha256_file(path)? != artifact.sha256 {
                return Err(anyhow::anyhow!(
                    "Maven resolver output failed integrity verification for {name}"
                ));
            }
        }

        self.emit_install_progress("install", "inspecting", Some(80));
        let inspection = self
            .run_sidecar_once(
                "inspect",
                staging.path(),
                "",
                "",
                "",
                "",
                &SidecarQuery::default(),
                SIDECAR_START_TIMEOUT,
            )
            .await?;
        if inspection.driver_classes.is_empty() {
            return Err(anyhow::anyhow!(
                "The installed bundle does not expose any JDBC Driver implementations"
            ));
        }

        let mut files = Vec::with_capacity(jar_paths.len());
        let mut total_size = 0_u64;
        for path in jar_paths {
            let metadata = fs::metadata(&path)?;
            total_size = total_size.saturating_add(metadata.len());
            files.push(JdbcDriverFile {
                name: path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| anyhow::anyhow!("JDBC driver JAR has an invalid file name"))?
                    .to_string(),
                size: metadata.len(),
                sha256: sha256_file(&path)?,
            });
        }

        let bundle_id = Uuid::new_v4().to_string();
        let bundle = JdbcDriverBundle {
            schema_version: 1,
            bundle_id: bundle_id.clone(),
            display_name: display_name.to_string(),
            maven_coordinate: coordinate.to_string(),
            repository_url: repository_url.clone(),
            installed_at: Utc::now().to_rfc3339(),
            driver_classes: inspection.driver_classes,
            files,
            total_size,
            source: "maven".to_string(),
            capabilities: None,
        };
        let mut manifest = serde_json::to_vec_pretty(&bundle)?;
        manifest.push(b'\n');
        self.emit_install_progress("install", "finalizing", Some(92));
        fs::write(staging.path().join("manifest.json"), manifest)?;
        let final_path = root.join(&bundle_id);
        fs::rename(staging.path(), &final_path)?;
        Ok(bundle)
    }

    pub async fn import_driver(
        &self,
        input: ImportJdbcDriverInput,
    ) -> anyhow::Result<JdbcDriverBundle> {
        self.emit_install_progress("import", "preparing", Some(0));
        let display_name = validate_display_name(&input.display_name)?;
        if input.paths.is_empty() {
            return Err(anyhow::anyhow!(
                "Select at least one JDBC driver JAR or directory"
            ));
        }

        let source_paths = input
            .paths
            .iter()
            .filter(|value| !value.trim().is_empty())
            .map(|value| PathBuf::from(value.trim()))
            .collect::<Vec<_>>();
        let jar_paths = collect_local_jar_paths(&source_paths)?;
        let root = self.drivers_root()?;
        fs::create_dir_all(&root)?;
        let staging = tempfile::Builder::new()
            .prefix(".import-")
            .tempdir_in(&root)?;
        let jars = staging.path().join("jars");
        fs::create_dir_all(&jars)?;

        let mut names = HashSet::new();
        let mut total_size = 0_u64;
        self.emit_install_progress("import", "copying", Some(30));
        for path in &jar_paths {
            let metadata = fs::metadata(path)?;
            total_size = total_size.saturating_add(metadata.len());
            if total_size > MAX_LOCAL_DRIVER_BYTES {
                return Err(anyhow::anyhow!(
                    "Local JDBC driver files exceed the 1 GiB limit"
                ));
            }
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .ok_or_else(|| anyhow::anyhow!("JDBC driver JAR has an invalid file name"))?;
            if !names.insert(name.to_ascii_lowercase()) {
                return Err(anyhow::anyhow!(
                    "Local JDBC driver files contain duplicate file names: {name}"
                ));
            }
            fs::copy(path, jars.join(name))?;
        }

        self.emit_install_progress("import", "inspecting", Some(65));
        let inspection = self
            .run_sidecar_once(
                "inspect",
                staging.path(),
                "",
                "",
                "",
                "",
                &SidecarQuery::default(),
                SIDECAR_START_TIMEOUT,
            )
            .await?;
        if inspection.driver_classes.is_empty() {
            return Err(anyhow::anyhow!(
                "The imported bundle does not expose any JDBC Driver implementations"
            ));
        }

        let mut files = Vec::with_capacity(jar_paths.len());
        for path in fs::read_dir(&jars)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
        {
            let metadata = fs::metadata(&path)?;
            files.push(JdbcDriverFile {
                name: path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| anyhow::anyhow!("JDBC driver JAR has an invalid file name"))?
                    .to_string(),
                size: metadata.len(),
                sha256: sha256_file(&path)?,
            });
        }
        files.sort_by(|left, right| left.name.cmp(&right.name));
        self.emit_install_progress("import", "verifying", Some(84));

        let bundle_id = Uuid::new_v4().to_string();
        let bundle = JdbcDriverBundle {
            schema_version: 1,
            bundle_id: bundle_id.clone(),
            display_name: display_name.to_string(),
            maven_coordinate: String::new(),
            repository_url: String::new(),
            installed_at: Utc::now().to_rfc3339(),
            driver_classes: inspection.driver_classes,
            files,
            total_size,
            source: "local".to_string(),
            capabilities: None,
        };
        let mut manifest = serde_json::to_vec_pretty(&bundle)?;
        manifest.push(b'\n');
        fs::write(staging.path().join("manifest.json"), manifest)?;

        let final_path = root.join(&bundle_id);
        self.emit_install_progress("import", "finalizing", Some(92));
        fs::rename(staging.path(), &final_path)?;
        Ok(bundle)
    }

    pub async fn storage_status(&self) -> anyhow::Result<JdbcStorageStatus> {
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?;
        let storage_root = app.path().app_data_dir()?;
        let drivers_root = self.drivers_root()?;
        let runtime_path = storage_root
            .join("jdbc-runtime")
            .join(jdbc_runtime::target());
        let current_runtime_path = jdbc_runtime::installed(app)
            .ok()
            .flatten()
            .map(|metadata| runtime_path.join(metadata.runtime_dir));
        let external_runtime_path = ConfigStore::new(app)
            .ok()
            .and_then(|store| store.load().ok())
            .and_then(|config| config.settings.jdbc_java_home.map(PathBuf::from));
        // Sizing directories and verifying driver bundles both walk the
        // filesystem and hash every jar, so they run on a blocking thread; the
        // 5s UI poll must not tie up an async worker.
        let scan = {
            let manager = self.clone();
            let storage_root = storage_root.clone();
            tokio::task::spawn_blocking(move || {
                manager.scan_storage(
                    &storage_root,
                    &drivers_root,
                    &runtime_path,
                    current_runtime_path.as_deref(),
                    external_runtime_path.as_deref(),
                )
            })
            .await
            .map_err(|error| anyhow::anyhow!("JDBC storage scan failed: {error}"))?
        }?;
        let (runtimes, host, system_memory_bytes, system_used_memory_bytes) =
            self.collect_runtime_metrics(&scan.drivers).await;
        Ok(JdbcStorageStatus {
            storage_root: storage_root.to_string_lossy().to_string(),
            total_bytes: scan.total_bytes,
            items: scan.items,
            runtimes,
            host,
            system_memory_bytes,
            system_used_memory_bytes,
            maven_cache_bytes: scan.maven_cache_bytes,
            managed_runtime_old_bytes: scan.managed_runtime_old_bytes,
        })
    }

    /// Synchronous half of `storage_status`. Callers must run it on a blocking
    /// thread: it sizes directories and verifies every driver bundle.
    fn scan_storage(
        &self,
        storage_root: &Path,
        drivers_root: &Path,
        runtime_path: &Path,
        current_runtime_path: Option<&Path>,
        external_runtime_path: Option<&Path>,
    ) -> anyhow::Result<JdbcStorageScan> {
        let mut items = vec![
            ("drivers", "JDBC drivers", drivers_root.to_path_buf()),
            (
                "maven",
                "Maven repository",
                storage_root.join("maven-repository"),
            ),
            ("audit", "Audit database", storage_root.join("audit.db")),
            (
                "access",
                "Access control",
                storage_root.join("access-control.db"),
            ),
            ("config", "Configuration", storage_root.join("config.toml")),
        ];
        if runtime_path.is_dir() && runtime_path.starts_with(storage_root) {
            items.push(("runtime", "Java Runtime", runtime_path.to_path_buf()));
        }
        // Debug logs are only created once the user enables debug logging, so
        // the category stays hidden until the "logs" folder actually exists.
        let logs_path = storage_root.join("logs");
        if logs_path.is_dir() {
            items.push(("logs", "Debug logs", logs_path));
        }
        let mut items = items
            .into_iter()
            .map(|(id, label, path)| JdbcStorageItem {
                id: id.to_string(),
                label: label.to_string(),
                bytes: path_size_bytes(&path),
                path: path.to_string_lossy().to_string(),
            })
            .collect::<Vec<_>>();
        // A user-selected external Runtime is not DataNexa-owned storage. Exclude it
        // even when the user happens to place it below the application data directory.
        let external_runtime_bytes = external_runtime_path
            .filter(|path| {
                *path != storage_root
                    && path.starts_with(storage_root)
                    && !path.starts_with(runtime_path)
            })
            .map(path_size_bytes)
            .unwrap_or(0);
        let total_bytes = path_size_bytes(storage_root).saturating_sub(external_runtime_bytes);
        let known_bytes = items.iter().map(|item| item.bytes).sum::<u64>();
        let other_bytes = total_bytes.saturating_sub(known_bytes);
        if other_bytes > 0 {
            items.push(JdbcStorageItem {
                id: "other".to_string(),
                label: "Other files".to_string(),
                path: storage_root.to_string_lossy().to_string(),
                bytes: other_bytes,
            });
        }
        let drivers = self.list_drivers()?;
        let maven_cache_bytes = items
            .iter()
            .find(|item| item.id == "maven")
            .map(|item| item.bytes)
            .unwrap_or_else(|| path_size_bytes(&storage_root.join("maven-repository")));
        // Old runtime bytes mirror what clear_jdbc_cache removes: every entry
        // under the managed runtime directory except the current.json
        // metadata and the runtime directory it points to.
        let managed_runtime_old_bytes = fs::read_dir(runtime_path)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry.file_name() != "current.json"
                            && current_runtime_path.is_none_or(|current| entry.path() != current)
                    })
                    .map(|entry| path_size_bytes(&entry.path()))
                    .sum()
            })
            .unwrap_or(0);
        Ok(JdbcStorageScan {
            items,
            total_bytes,
            maven_cache_bytes,
            managed_runtime_old_bytes,
            drivers,
        })
    }

    pub async fn clear_jdbc_cache(&self, selection: JdbcCacheSelection) -> anyhow::Result<()> {
        let app = self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?;
        if selection.maven {
            let cache_path = app.path().app_data_dir()?.join("maven-repository");
            match fs::symlink_metadata(&cache_path) {
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        return Err(anyhow::anyhow!(
                            "Maven repository path must not be a symbolic link"
                        ));
                    }
                    if !metadata.is_dir() {
                        return Err(anyhow::anyhow!("Maven repository path is not a directory"));
                    }
                    fs::remove_dir_all(&cache_path)?;
                    fs::create_dir_all(&cache_path)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir_all(&cache_path)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        if selection.old_runtimes {
            jdbc_runtime::clear_cache(app)?;
        }
        // Debug logs can only be cleared while debug logging is off, so an
        // active logging session is never wiped mid-troubleshooting.
        if selection.debug_logs && !crate::debug_log::is_enabled() {
            crate::debug_log::clear();
        }
        Ok(())
    }

    pub async fn delete_driver(
        &self,
        bundle_id: &str,
        connections: &[ConnectionConfig],
    ) -> anyhow::Result<()> {
        if !valid_bundle_id(bundle_id) {
            return Err(anyhow::anyhow!("Invalid JDBC driver bundle ID"));
        }
        if connections.iter().any(|connection| {
            connection.kind == DbKind::Jdbc
                && connection.jdbc_bundle_id.as_deref() == Some(bundle_id)
        }) {
            return Err(anyhow::anyhow!(
                "This JDBC driver is referenced by a saved connection and cannot be deleted"
            ));
        }
        let root = self.drivers_root()?;
        let target = root.join(bundle_id);
        if !target.is_dir() {
            return Err(anyhow::anyhow!("JDBC driver bundle was not found"));
        }
        self.stop_driver_sessions(bundle_id).await?;
        fs::remove_dir_all(target)?;
        Ok(())
    }

    pub fn ensure_bundle_exists(&self, bundle_id: &str) -> anyhow::Result<()> {
        let path = self.bundle_path(bundle_id)?;
        let bundle = read_manifest(&path)?;
        if bundle.bundle_id != bundle_id {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle is incomplete or damaged"
            ));
        }
        verify_bundle_files(&path, &bundle)?;
        Ok(())
    }

    /// Folds a sidecar capability probe into the bundle's manifest. The probe
    /// result is stable for a given driver, so the manifest is only rewritten
    /// when the stored knowledge actually changes; several connections sharing
    /// one bundle therefore cost at most one write in total. Failures are
    /// logged and swallowed: capability tracking must never break a query or
    /// connection test that otherwise succeeded.
    fn absorb_capabilities(
        &self,
        bundle_id: &str,
        probe: Option<&SidecarCapabilities>,
        response: &SidecarResponse,
    ) {
        let Some(probe) = probe else {
            return;
        };
        let read_only = probe.read_only.supported;
        let query_timeout = probe.query_timeout.supported;
        if read_only.is_none() && query_timeout.is_none() {
            return;
        }
        if let Some(supported) = read_only {
            if !supported {
                crate::debug_log::warn(
                    "jdbc",
                    format_args!(
                        "driver rejected connection.setReadOnly (bundle_id={}, detail={})",
                        bundle_id,
                        probe.read_only.detail.as_deref().unwrap_or("unavailable")
                    ),
                );
            }
        }
        if let Some(supported) = query_timeout {
            if !supported {
                crate::debug_log::warn(
                    "jdbc",
                    format_args!(
                        "driver rejected statement.setQueryTimeout (bundle_id={}, detail={})",
                        bundle_id,
                        probe
                            .query_timeout
                            .detail
                            .as_deref()
                            .unwrap_or("unavailable")
                    ),
                );
            }
        }
        let Ok(bundle_path) = self.bundle_path(bundle_id) else {
            return;
        };
        let Ok(mut bundle) = read_manifest(&bundle_path) else {
            return;
        };
        // Merge instead of replace: a probe only covers what it could test
        // (e.g. a query response carries no driver metadata, and a test that
        // could not create a statement has no timeout answer), so unset
        // fields must not erase knowledge an earlier probe established.
        let previous = bundle.capabilities.take();
        let updated = JdbcDriverCapabilities {
            read_only: read_only.or_else(|| previous.as_ref().and_then(|value| value.read_only)),
            query_timeout: query_timeout
                .or_else(|| previous.as_ref().and_then(|value| value.query_timeout)),
            probed_at: Utc::now().to_rfc3339(),
            driver_name: non_empty(response.driver_name.clone()).or_else(|| {
                previous
                    .as_ref()
                    .and_then(|value| value.driver_name.clone())
            }),
            driver_version: non_empty(response.driver_version.clone()).or_else(|| {
                previous
                    .as_ref()
                    .and_then(|value| value.driver_version.clone())
            }),
            database_product: non_empty(response.database_product.clone()).or_else(|| {
                previous
                    .as_ref()
                    .and_then(|value| value.database_product.clone())
            }),
        };
        let needs_write = match &previous {
            None => true,
            Some(stored) => {
                stored.read_only != updated.read_only
                    || stored.query_timeout != updated.query_timeout
                    || stored.driver_name != updated.driver_name
                    || stored.driver_version != updated.driver_version
                    || stored.database_product != updated.database_product
            }
        };
        if !needs_write {
            bundle.capabilities = previous;
            return;
        }
        bundle.capabilities = Some(updated);
        if let Err(error) = write_manifest_atomic(&bundle_path, &bundle) {
            crate::debug_log::warn(
                "jdbc",
                format_args!(
                    "failed to persist driver capability probe (bundle_id={}, error={})",
                    bundle_id, error
                ),
            );
        }
    }

    /// Connection test outcome for JDBC connections: the elapsed time plus the
    /// driver/server metadata the sidecar already fetched.
    pub async fn test_connection(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        password_override: Option<&str>,
    ) -> anyhow::Result<JdbcTestReport> {
        if config.kind != DbKind::Jdbc {
            return Err(anyhow::anyhow!("Connection is not a JDBC connection"));
        }
        let bundle_id = required(config.jdbc_bundle_id.as_deref(), "JDBC driver")?;
        let jdbc_url = required(config.jdbc_url.as_deref(), "JDBC URL")?;
        let bundle_path = self.bundle_path(bundle_id)?;
        self.ensure_bundle_exists(bundle_id)?;
        let stored_password = if password_override.is_none() {
            match config.credential_ref.as_deref() {
                Some(credential_ref) => vault
                    .get(credential_ref)?
                    .unwrap_or_else(|| Zeroizing::new(String::new())),
                None => Zeroizing::new(String::new()),
            }
        } else {
            Zeroizing::new(String::new())
        };
        let password = password_override.unwrap_or(stored_password.as_str());
        let started = Instant::now();
        let response = self
            .run_sidecar(
                "test_connection",
                &bundle_path,
                jdbc_url,
                config.username.as_deref().unwrap_or(""),
                password,
                config.jdbc_driver_class.as_deref().unwrap_or(""),
                SidecarQuery {
                    connection_id: Some(&config.id),
                    ..SidecarQuery::default()
                },
                Duration::from_millis(config.query_timeout_ms.clamp(500, 60_000)),
            )
            .await?;
        if response.database_product.is_empty() {
            return Err(anyhow::anyhow!(
                "JDBC connection did not return database metadata"
            ));
        }
        self.absorb_capabilities(bundle_id, response.capabilities.as_ref(), &response);
        Ok(JdbcTestReport {
            elapsed: started.elapsed(),
            database_product: response.database_product,
            database_version: response.database_version,
            driver_name: response.driver_name,
            driver_version: response.driver_version,
        })
    }

    pub async fn list_schema(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
    ) -> anyhow::Result<Vec<TableInfo>> {
        let (bundle_path, jdbc_url, username, password, driver_class) =
            self.connection_context(config, vault, None)?;
        let response = self
            .run_sidecar(
                "list_schema",
                &bundle_path,
                &jdbc_url,
                &username,
                &password,
                &driver_class,
                SidecarQuery {
                    connection_id: Some(&config.id),
                    ..SidecarQuery::default()
                },
                query_timeout(config),
            )
            .await?;
        Ok(response.tables)
    }

    pub async fn describe_table(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        schema: Option<&str>,
        table: &str,
    ) -> anyhow::Result<Vec<ColumnInfo>> {
        validate_identifier(table)?;
        if let Some(schema) = schema {
            validate_identifier(schema)?;
        }
        let (bundle_path, jdbc_url, username, password, driver_class) =
            self.connection_context(config, vault, None)?;
        let response = self
            .run_sidecar(
                "describe_table",
                &bundle_path,
                &jdbc_url,
                &username,
                &password,
                &driver_class,
                SidecarQuery {
                    connection_id: Some(&config.id),
                    schema,
                    table: Some(table),
                    ..SidecarQuery::default()
                },
                query_timeout(config),
            )
            .await?;
        Ok(response.columns)
    }

    pub async fn describe_tables_batch(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        targets: &[(Option<String>, String)],
    ) -> anyhow::Result<Vec<crate::db::DescribedTable>> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        for (schema, table) in targets {
            validate_identifier(table)?;
            if let Some(schema) = schema.as_deref() {
                validate_identifier(schema)?;
            }
        }
        let mut out = Vec::with_capacity(targets.len());
        for (schema, table) in targets {
            match self
                .describe_table(config, vault, schema.as_deref(), table)
                .await
            {
                Ok(columns) => out.push(crate::db::DescribedTable {
                    schema: schema.clone(),
                    table: table.clone(),
                    status: if columns.is_empty() {
                        "not_found"
                    } else {
                        "ok"
                    },
                    columns,
                }),
                Err(error)
                    if error
                        .downcast_ref::<SidecarError>()
                        .is_some_and(|sidecar| sidecar.code == "table_not_found") =>
                {
                    out.push(crate::db::DescribedTable {
                        schema: schema.clone(),
                        table: table.clone(),
                        status: "not_found",
                        columns: Vec::new(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(out)
    }

    pub async fn search_catalog(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        query: Option<&str>,
        include_columns: bool,
        limit: usize,
    ) -> anyhow::Result<crate::db::CatalogResult> {
        let tables = self.list_schema(config, vault).await?;
        let needle = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_lowercase);

        if !include_columns {
            let mut matched = Vec::new();
            let mut truncated = false;
            for table in tables {
                if let Some(q) = &needle {
                    let hit = table.name.to_lowercase().contains(q)
                        || table
                            .schema
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(q));
                    if !hit {
                        continue;
                    }
                }
                if matched.len() >= limit {
                    truncated = true;
                    break;
                }
                matched.push(crate::db::CatalogTable {
                    schema: table.schema,
                    name: table.name,
                    table_type: table.table_type,
                    columns: None,
                });
            }
            return Ok(crate::db::CatalogResult {
                tables: matched,
                truncated,
            });
        }

        const JDBC_COLUMN_SCAN_CAP: usize = 50;
        let mut matched = Vec::new();
        let mut truncated = false;
        for (index, table) in tables.into_iter().enumerate() {
            if index >= JDBC_COLUMN_SCAN_CAP {
                truncated = true;
                break;
            }
            if validate_identifier(&table.name).is_err()
                || table
                    .schema
                    .as_deref()
                    .is_some_and(|s| validate_identifier(s).is_err())
            {
                continue;
            }
            let cols = match self
                .describe_table(config, vault, table.schema.as_deref(), &table.name)
                .await
            {
                Ok(cols) => cols,
                Err(error)
                    if error
                        .downcast_ref::<SidecarError>()
                        .is_some_and(|sidecar| sidecar.code == "table_not_found") =>
                {
                    Vec::new()
                }
                Err(error) => return Err(error),
            };
            if let Some(q) = &needle {
                let table_hit = table.name.to_lowercase().contains(q)
                    || table
                        .schema
                        .as_deref()
                        .is_some_and(|s| s.to_lowercase().contains(q));
                let col_hit = cols.iter().any(|c| c.name.to_lowercase().contains(q));
                if !table_hit && !col_hit {
                    continue;
                }
            }
            if matched.len() >= limit {
                truncated = true;
                break;
            }
            matched.push(crate::db::CatalogTable {
                schema: table.schema,
                name: table.name,
                table_type: table.table_type,
                columns: Some(cols),
            });
        }
        Ok(crate::db::CatalogResult {
            tables: matched,
            truncated,
        })
    }

    pub async fn execute_readonly(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        sql: &str,
        text: &crate::i18n::BackendText,
    ) -> anyhow::Result<(crate::policy::PolicyCheckResult, Option<QueryResult>)> {
        let policy =
            crate::policy::PolicyEngine::check_with_text(&DbKind::Jdbc, sql, config.max_rows, text);
        if !policy.allowed {
            return Ok((policy, None));
        }
        let rewritten = policy
            .rewritten_sql
            .clone()
            .ok_or_else(|| anyhow::anyhow!("policy accepted SQL without a rewritten statement"))?;
        let result = self
            .query(
                config,
                vault,
                &rewritten,
                rewritten.clone(),
                config.max_rows.max(1),
            )
            .await?;
        Ok((policy, Some(result)))
    }

    async fn query(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        sql: &str,
        rewritten_sql: String,
        max_rows: u32,
    ) -> anyhow::Result<QueryResult> {
        let (bundle_path, jdbc_url, username, password, driver_class) =
            self.connection_context(config, vault, None)?;
        let started = Instant::now();
        let response = self
            .run_sidecar(
                "query",
                &bundle_path,
                &jdbc_url,
                &username,
                &password,
                &driver_class,
                SidecarQuery {
                    connection_id: Some(&config.id),
                    sql: Some(sql),
                    max_rows: Some(max_rows),
                    max_result_bytes: Some(config.max_result_bytes),
                    query_timeout_ms: Some(config.query_timeout_ms),
                    ..SidecarQuery::default()
                },
                query_timeout(config),
            )
            .await?;
        self.absorb_capabilities(
            config.jdbc_bundle_id.as_deref().unwrap_or_default(),
            response.capabilities.as_ref(),
            &response,
        );
        Ok(QueryResult {
            columns: response.column_names,
            rows: response.rows,
            row_count: response.row_count,
            truncated: response.truncated,
            truncation_reason: response.truncation_reason,
            truncated_cells: response.truncated_cells,
            returned_bytes: response.returned_bytes,
            elapsed_ms: started.elapsed().as_millis() as u64,
            rewritten_sql,
        })
    }

    fn connection_context(
        &self,
        config: &ConnectionConfig,
        vault: &CredentialVault,
        password_override: Option<&str>,
    ) -> anyhow::Result<(PathBuf, String, String, String, String)> {
        if config.kind != DbKind::Jdbc {
            return Err(anyhow::anyhow!("Connection is not a JDBC connection"));
        }
        let bundle_id = required(config.jdbc_bundle_id.as_deref(), "JDBC driver")?;
        let jdbc_url = required(config.jdbc_url.as_deref(), "JDBC URL")?;
        let bundle_path = self.bundle_path(bundle_id)?;
        self.ensure_bundle_exists(bundle_id)?;
        let stored_password = if password_override.is_none() {
            match config.credential_ref.as_deref() {
                Some(credential_ref) => vault
                    .get(credential_ref)?
                    .unwrap_or_else(|| Zeroizing::new(String::new())),
                None => Zeroizing::new(String::new()),
            }
        } else {
            Zeroizing::new(String::new())
        };
        let password = password_override
            .unwrap_or(stored_password.as_str())
            .to_string();
        Ok((
            bundle_path,
            jdbc_url.to_string(),
            config.username.clone().unwrap_or_default(),
            password,
            config.jdbc_driver_class.clone().unwrap_or_default(),
        ))
    }

    async fn runtime_status(&self) -> JdbcRuntimeStatus {
        let sidecar_available = self.sidecar_path().is_ok();
        let managed_version = self
            .app
            .as_ref()
            .and_then(|app| jdbc_runtime::installed(app).ok().flatten())
            .map(|runtime| runtime.version);
        let Ok((java, source)) = self.java_executable() else {
            return JdbcRuntimeStatus {
                available: false,
                source: "unavailable".to_string(),
                target: jdbc_runtime::target().to_string(),
                java_version: None,
                managed_version,
                update_available: None,
                sidecar_available,
            };
        };
        let java = normalize_java_path(java);
        let mut java_version = None;
        for _ in 0..2 {
            let mut command = Command::new(&java);
            command
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            configure_hidden_process(&mut command);
            command.kill_on_drop(true);
            let output = timeout(JAVA_PROBE_TIMEOUT, command.output()).await;
            java_version = output
                .ok()
                .and_then(Result::ok)
                .filter(|result| result.status.success())
                .and_then(|result| {
                    String::from_utf8(result.stderr)
                        .ok()
                        .and_then(|text| text.lines().next().map(sanitize_runtime_text))
                });
            if java_version.is_some() {
                break;
            }
        }
        JdbcRuntimeStatus {
            available: sidecar_available,
            source,
            target: jdbc_runtime::target().to_string(),
            java_version,
            managed_version,
            update_available: None,
            sidecar_available,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_sidecar(
        &self,
        action: &str,
        bundle_path: &Path,
        jdbc_url: &str,
        username: &str,
        password: &str,
        driver_class: &str,
        query: SidecarQuery<'_>,
        operation_timeout: Duration,
    ) -> anyhow::Result<SidecarResponse> {
        let connection_id = query.connection_id.unwrap_or_default();
        let session_key = format!(
            "{}:{}",
            connection_id,
            jdbc_session_key(bundle_path, jdbc_url, username, password, driver_class)
        );
        // A submitted request may already have executed. Never replay it after
        // transport failure or cancellation; the next request gets a fresh session.
        self.run_sidecar_session(
            &session_key,
            action,
            bundle_path,
            jdbc_url,
            username,
            password,
            driver_class,
            &query,
            operation_timeout,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_sidecar_session(
        &self,
        session_key: &str,
        action: &str,
        bundle_path: &Path,
        jdbc_url: &str,
        username: &str,
        password: &str,
        driver_class: &str,
        query: &SidecarQuery<'_>,
        operation_timeout: Duration,
    ) -> anyhow::Result<SidecarResponse> {
        let generation = self.session_generation.load(Ordering::Acquire);
        let session = self
            .get_or_create_session(
                session_key,
                bundle_path,
                query.connection_id.unwrap_or_default(),
                generation,
            )
            .await?;
        let request_id = session
            .next_request_id
            .fetch_add(1, Ordering::Relaxed)
            .to_string();
        let bundle_path = normalize_java_path(bundle_path.to_path_buf());
        let bundle_path = bundle_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("JDBC driver bundle path is not valid UTF-8"))?;
        let request = SidecarRequest {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            action,
            bundle_path,
            jdbc_url,
            username,
            password,
            driver_class,
            sql: query.sql,
            schema: query.schema,
            table: query.table,
            max_rows: query.max_rows,
            max_result_bytes: query.max_result_bytes,
            query_timeout_ms: query.query_timeout_ms,
            maven_coordinate: query.maven_coordinate,
            maven_repository: query.maven_repository,
            maven_local_repository: query.maven_local_repository,
            maven_output_directory: query.maven_output_directory,
        };
        session.invoke(request, operation_timeout).await
    }

    async fn get_or_create_session(
        &self,
        session_key: &str,
        bundle_path: &Path,
        connection_id: &str,
        generation: u64,
    ) -> anyhow::Result<Arc<JdbcSidecarSession>> {
        let mut sessions = self.sessions.lock().await;
        if generation != self.session_generation.load(Ordering::Acquire) {
            return Err(anyhow::anyhow!("JDBC session cancelled"));
        }
        if let Some(session) = sessions.get(session_key) {
            if !session.cancellation.is_cancelled() {
                return Ok(session.clone());
            }
        }
        if let Some(session) = sessions.remove(session_key) {
            session.shutdown("discarding interrupted session").await;
        }
        let (java, _) = self.java_executable()?;
        let java = normalize_java_path(java);
        let sidecar = normalize_java_path(self.sidecar_path()?);
        // Timed from just before the spawn: the JVM finishes booting only when
        // the first request completes, so the ready entry reports the real
        // cold start cost rather than just the process creation time.
        let started_at = Instant::now();
        let mut command = Command::new(&java);
        command
            .arg("-Dfile.encoding=UTF-8")
            .arg("-Dsun.stdout.encoding=UTF-8")
            .arg("-Dsun.stderr.encoding=UTF-8")
            .arg("-jar")
            .arg(&sidecar)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_hidden_process(&mut command);
        command.kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            anyhow::anyhow!(
                "JDBC runtime could not be started: {}",
                sanitize_error(error.to_string())
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("JDBC sidecar stdin was unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("JDBC sidecar stdout was unavailable"))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                let mut reported = false;
                loop {
                    match reader.read_line(&mut line).await {
                        Ok(0) => break,
                        Ok(_) => {
                            if !reported {
                                crate::debug_log::warn("jdbc", format_args!(
                                    "JDBC driver emitted diagnostics; unstructured content omitted for privacy"
                                ));
                                reported = true;
                            }
                            line.clear();
                        }
                        Err(error) => {
                            crate::debug_log::warn(
                                "jdbc",
                                format_args!("failed to read sidecar diagnostics: {error}"),
                            );
                            break;
                        }
                    }
                }
            });
        }
        let bundle_id = bundle_path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("unknown")
            .to_string();
        let sidecar_pid = child.id().unwrap_or(0);
        let session = Arc::new(JdbcSidecarSession {
            connection_id: connection_id.to_string(),
            cancellation: CancellationToken::new(),
            bundle_id: bundle_id.clone(),
            sidecar_pid,
            started_at,
            startup_logged: AtomicBool::new(false),
            process: Mutex::new(JdbcSidecarProcess {
                child,
                stdin,
                stdout: BufReader::new(stdout),
            }),
            next_request_id: AtomicU64::new(1),
        });
        // A successful spawn is enough to publish the session. The first real
        // request is serialized through the same process lock and will surface
        // startup failures to the caller.
        crate::debug_log::info(
            "jdbc",
            format_args!(
                "JDBC sidecar spawned (bundle={}, pid={})",
                bundle_id, sidecar_pid
            ),
        );
        sessions.insert(session_key.to_string(), session.clone());
        Ok(session)
    }

    /// One lightweight sysinfo pass produces both JDBC sidecar rows and DataNexa
    /// host usage. The `System` instance is kept alive so `cpu_usage()` has a
    /// previous sample interval to compare against.
    async fn collect_runtime_metrics(
        &self,
        drivers: &[JdbcDriverBundle],
    ) -> (Vec<JdbcDriverRuntimeInfo>, AppHostRuntimeInfo, u64, u64) {
        let drivers = drivers.to_vec();
        let drivers_fallback = drivers.clone();
        // PIDs come from the session cache: taking the process lock here would
        // stall the poll for as long as a running query holds it.
        let sessions = self.sessions.lock().await;
        let mut pids_by_bundle = HashMap::<String, Vec<u32>>::new();
        for session in sessions.values() {
            if session.sidecar_pid != 0 {
                pids_by_bundle
                    .entry(session.bundle_id.clone())
                    .or_default()
                    .push(session.sidecar_pid);
            }
        }
        drop(sessions);
        let sidecar_pids = pids_by_bundle
            .values()
            .flatten()
            .copied()
            .collect::<HashSet<_>>();

        tokio::task::spawn_blocking(move || {
            let mut system = process_system()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            system.refresh_memory();
            let system_memory_bytes = system.total_memory();
            let system_used_memory_bytes = system.used_memory();
            let mut host_cache = HOST_PID_CACHE
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let self_pid = std::process::id();
            let now = Instant::now();
            let needs_discovery = match host_cache.as_ref() {
                Some(cache) => {
                    now.duration_since(cache.sampled_at) >= HOST_PID_DISCOVERY_TTL
                        || !cache.pids.contains(&self_pid)
                }
                None => true,
            };

            let host_pids = if needs_discovery {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::All,
                    true,
                    process_refresh_kind(),
                );
                let pids = discover_host_pids(&system, &sidecar_pids);
                *host_cache = Some(HostPidCache {
                    pids: pids.clone(),
                    sampled_at: now,
                });
                pids
            } else {
                let cached = host_cache
                    .as_ref()
                    .map(|cache| cache.pids.clone())
                    .unwrap_or_default();
                let mut watch = cached.clone();
                watch.extend(sidecar_pids.iter().copied());
                watch.insert(self_pid);
                let watch_list = watch.into_iter().map(Pid::from_u32).collect::<Vec<_>>();
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&watch_list),
                    true,
                    process_refresh_kind(),
                );
                if system.process(Pid::from_u32(self_pid)).is_none() {
                    *host_cache = None;
                }
                cached
            };

            let mut host_stats = HashMap::<u32, ProcessStats>::new();
            for pid in host_pids.iter().copied().chain([self_pid]) {
                if host_stats.contains_key(&pid) {
                    continue;
                }
                if let Some(stat) = snapshot_process_stats(&system, pid) {
                    host_stats.insert(pid, stat);
                }
            }
            let mut sidecar_stats = HashMap::<u32, ProcessStats>::new();
            for pid in &sidecar_pids {
                if let Some(stat) = snapshot_process_stats(&system, *pid) {
                    sidecar_stats.insert(*pid, stat);
                }
            }

            let runtimes = drivers
                .iter()
                .map(|driver| {
                    let pids = pids_by_bundle
                        .get(&driver.bundle_id)
                        .cloned()
                        .unwrap_or_default();
                    let mut memory_bytes = 0_u64;
                    let mut cpu_percent = 0_f32;
                    let mut running = 0_usize;
                    for pid in &pids {
                        if let Some(stat) = sidecar_stats.get(pid) {
                            running += 1;
                            memory_bytes = memory_bytes.saturating_add(stat.memory_bytes);
                            cpu_percent += stat.cpu_percent;
                        }
                    }
                    let status = if pids.is_empty() {
                        "stopped"
                    } else if running == pids.len() {
                        "running"
                    } else {
                        "error"
                    };
                    JdbcDriverRuntimeInfo {
                        bundle_id: driver.bundle_id.clone(),
                        display_name: driver.display_name.clone(),
                        status: status.to_string(),
                        health: if status == "running" {
                            "healthy".to_string()
                        } else {
                            status.to_string()
                        },
                        process_count: running,
                        memory_bytes,
                        cpu_percent,
                    }
                })
                .collect::<Vec<_>>();

            let mut host = AppHostRuntimeInfo {
                process_count: 0,
                memory_bytes: 0,
                cpu_percent: 0.0,
                processes: Vec::new(),
            };
            for (pid, stat) in &host_stats {
                host.process_count += 1;
                host.memory_bytes = host.memory_bytes.saturating_add(stat.memory_bytes);
                host.cpu_percent += stat.cpu_percent;
                host.processes.push(ProcessUsageInfo {
                    pid: *pid,
                    name: if stat.name.is_empty() {
                        format!("pid {pid}")
                    } else {
                        stat.name.clone()
                    },
                    memory_bytes: stat.memory_bytes,
                    cpu_percent: stat.cpu_percent,
                });
            }
            host.processes.sort_by(|left, right| {
                right
                    .cpu_percent
                    .total_cmp(&left.cpu_percent)
                    .then(right.memory_bytes.cmp(&left.memory_bytes))
                    .then(left.pid.cmp(&right.pid))
            });
            (
                runtimes,
                host,
                system_memory_bytes,
                system_used_memory_bytes,
            )
        })
        .await
        .unwrap_or_else(|_| {
            let runtimes = drivers_fallback
                .iter()
                .map(|driver| JdbcDriverRuntimeInfo {
                    bundle_id: driver.bundle_id.clone(),
                    display_name: driver.display_name.clone(),
                    status: "error".to_string(),
                    health: "error".to_string(),
                    process_count: 0,
                    memory_bytes: 0,
                    cpu_percent: 0.0,
                })
                .collect();
            (
                runtimes,
                AppHostRuntimeInfo {
                    process_count: 0,
                    memory_bytes: 0,
                    cpu_percent: 0.0,
                    processes: Vec::new(),
                },
                0_u64,
                0_u64,
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_sidecar_once(
        &self,
        action: &str,
        bundle_path: &Path,
        jdbc_url: &str,
        username: &str,
        password: &str,
        driver_class: &str,
        query: &SidecarQuery<'_>,
        operation_timeout: Duration,
    ) -> anyhow::Result<SidecarResponse> {
        let (java, _) = self.java_executable()?;
        let java = normalize_java_path(java);
        let sidecar = normalize_java_path(self.sidecar_path()?);
        let bundle_path = normalize_java_path(bundle_path.to_path_buf());
        let bundle_path = bundle_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("JDBC driver bundle path is not valid UTF-8"))?;
        let request_id = Uuid::new_v4().to_string();
        let request = SidecarRequest {
            protocol_version: PROTOCOL_VERSION,
            request_id: request_id.clone(),
            action,
            bundle_path,
            jdbc_url,
            username,
            password,
            driver_class,
            sql: query.sql,
            schema: query.schema,
            table: query.table,
            max_rows: query.max_rows,
            max_result_bytes: query.max_result_bytes,
            query_timeout_ms: query.query_timeout_ms,
            maven_coordinate: query.maven_coordinate,
            maven_repository: query.maven_repository,
            maven_local_repository: query.maven_local_repository,
            maven_output_directory: query.maven_output_directory,
        };
        let mut payload = Zeroizing::new(serde_json::to_vec(&request)?);
        payload.push(b'\n');

        let mut command = Command::new(&java);
        command
            .arg("-Dfile.encoding=UTF-8")
            .arg("-Dsun.stdout.encoding=UTF-8")
            .arg("-Dsun.stderr.encoding=UTF-8")
            .arg("-jar")
            .arg(&sidecar)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_hidden_process(&mut command);
        command.kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            anyhow::anyhow!(
                "JDBC runtime could not be started: {}",
                sanitize_error(error.to_string())
            )
        })?;
        child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("JDBC sidecar stdin was unavailable"))?
            .write_all(payload.as_slice())
            .await?;
        payload.zeroize();

        let output = timeout(operation_timeout, child.wait_with_output())
            .await
            .map_err(|_| anyhow::anyhow!("JDBC operation timed out"))??;
        if output.stdout.len() > MAX_SIDECAR_RESPONSE_BYTES {
            return Err(anyhow::anyhow!(
                "JDBC sidecar response exceeded the size limit"
            ));
        }
        if !output.status.success() && output.stdout.is_empty() {
            return Err(anyhow::anyhow!(
                "JDBC sidecar exited unexpectedly: {} (java={}, sidecar={})",
                sanitize_error(String::from_utf8_lossy(&output.stderr)),
                java.display(),
                sidecar.display()
            ));
        }
        let response: SidecarResponse = serde_json::from_slice(&output.stdout)
            .map_err(|_| anyhow::anyhow!("JDBC sidecar returned an invalid response"))?;
        if response.protocol_version != PROTOCOL_VERSION || response.request_id != request_id {
            return Err(anyhow::anyhow!("JDBC sidecar protocol validation failed"));
        }
        if !response.ok {
            let error = response.error.unwrap_or(SidecarError {
                code: "sidecar_error".to_string(),
                message: "JDBC operation failed".to_string(),
            });
            return Err(anyhow::anyhow!(
                "JDBC {}: {}",
                sanitize_error(&error.code),
                sanitize_error(&error.message)
            ));
        }
        Ok(response)
    }

    fn drivers_root(&self) -> anyhow::Result<PathBuf> {
        Ok(self
            .app
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("JDBC manager is unavailable in this test context"))?
            .path()
            .app_data_dir()?
            .join("jdbc-drivers"))
    }

    fn bundle_path(&self, bundle_id: &str) -> anyhow::Result<PathBuf> {
        if !valid_bundle_id(bundle_id) {
            return Err(anyhow::anyhow!("Invalid JDBC driver bundle ID"));
        }
        Ok(self.drivers_root()?.join(bundle_id))
    }

    fn java_executable(&self) -> anyhow::Result<(PathBuf, String)> {
        let executable = if cfg!(windows) { "java.exe" } else { "java" };
        if let Some(app) = self.app.as_ref() {
            if let Ok(config) = ConfigStore::new(app).and_then(|store| store.load()) {
                if let Some(home) = config.settings.jdbc_java_home {
                    let configured = resolve_java_path(PathBuf::from(home), executable);
                    if configured.is_file() {
                        return Ok((normalize_java_path(configured), "external".to_string()));
                    }
                    return Err(anyhow::anyhow!(
                        "The selected external Java Runtime is unavailable"
                    ));
                }
            }
            if let Some((managed, _metadata)) = jdbc_runtime::java_path(app)? {
                return Ok((normalize_java_path(managed), "managed".to_string()));
            }
            for root in runtime_roots(app) {
                for relative in [
                    ["jdbc-runtime", "bin", executable].as_slice(),
                    ["jdbc-runtime", executable].as_slice(),
                ] {
                    let embedded = normalize_java_path(
                        relative
                            .iter()
                            .fold(root.clone(), |path, part| path.join(part)),
                    );
                    if embedded.is_file() {
                        return Ok((normalize_java_path(embedded), "embedded".to_string()));
                    }
                }
            }
        }
        Err(anyhow::anyhow!(
            "DataNexa Java Runtime is not installed. Download it or select an external Java Runtime."
        ))
    }

    fn sidecar_path(&self) -> anyhow::Result<PathBuf> {
        if let Some(path) = std::env::var_os("DATANEXA_JDBC_SIDECAR") {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Ok(normalize_java_path(path));
            }
        }
        if let Some(app) = self.app.as_ref() {
            for root in runtime_roots(app) {
                for relative in [
                    ["datanexa-jdbc-sidecar.jar"].as_slice(),
                    ["jdbc-runtime", "lib", "datanexa-jdbc-sidecar.jar"].as_slice(),
                    ["jdbc-runtime", "datanexa-jdbc-sidecar.jar"].as_slice(),
                ] {
                    let embedded = normalize_java_path(
                        relative
                            .iter()
                            .fold(root.clone(), |path, part| path.join(part)),
                    );
                    if embedded.is_file() {
                        return Ok(normalize_java_path(embedded));
                    }
                }
            }
        }
        let development = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("jdbc-sidecar")
            .join("target")
            .join("datanexa-jdbc-sidecar.jar");
        if development.is_file() {
            return Ok(normalize_java_path(development));
        }
        Err(anyhow::anyhow!(
            "JDBC sidecar is unavailable. Build jdbc-sidecar/pom.xml or prepare the bundled runtime."
        ))
    }
}

struct JdbcInvocation<'a> {
    process: MutexGuard<'a, JdbcSidecarProcess>,
    cancellation: &'a CancellationToken,
    completed: bool,
}

impl Drop for JdbcInvocation<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.cancellation.cancel();
            if let Err(error) = self.process.child.start_kill() {
                crate::debug_log::warn(
                    "jdbc",
                    format_args!("failed to terminate interrupted sidecar: {error}"),
                );
            }
        }
    }
}

impl JdbcSidecarSession {
    async fn invoke(
        &self,
        request: SidecarRequest<'_>,
        operation_timeout: Duration,
    ) -> anyhow::Result<SidecarResponse> {
        let request_id = request.request_id.clone();
        let mut payload = Zeroizing::new(serde_json::to_vec(&request)?);
        payload.push(b'\n');
        let invoke = async {
            let process = self.process.lock().await;
            let mut invocation = JdbcInvocation {
                process,
                cancellation: &self.cancellation,
                completed: false,
            };
            if self.cancellation.is_cancelled() {
                return Err(anyhow::anyhow!("JDBC session cancelled"));
            }
            let process = &mut *invocation.process;
            process
                .stdin
                .write_all(payload.as_slice())
                .await
                .map_err(|error| anyhow::anyhow!("JDBC sidecar stdin failed: {error}"))?;
            process
                .stdin
                .flush()
                .await
                .map_err(|error| anyhow::anyhow!("JDBC sidecar stdin flush failed: {error}"))?;
            let mut response_bytes = Vec::new();
            let read = process
                .stdout
                .read_until(b'\n', &mut response_bytes)
                .await
                .map_err(|error| anyhow::anyhow!("JDBC sidecar stdout failed: {error}"))?;
            if read == 0 {
                let status = process
                    .child
                    .try_wait()
                    .ok()
                    .flatten()
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "unknown status".to_string());
                return Err(anyhow::anyhow!(
                    "JDBC sidecar exited unexpectedly: {status}"
                ));
            }
            if response_bytes.len() > MAX_SIDECAR_RESPONSE_BYTES {
                return Err(anyhow::anyhow!(
                    "JDBC sidecar response exceeded the size limit"
                ));
            }
            let response: SidecarResponse = serde_json::from_slice(&response_bytes)
                .map_err(|_| anyhow::anyhow!("JDBC sidecar returned an invalid response"))?;
            if response.protocol_version != PROTOCOL_VERSION || response.request_id != request_id {
                return Err(anyhow::anyhow!("JDBC sidecar protocol validation failed"));
            }
            invocation.completed = true;
            if !response.ok {
                let error = response.error.unwrap_or(SidecarError {
                    code: "sidecar_error".to_string(),
                    message: "JDBC operation failed".to_string(),
                });
                if error.code == "connection_lost" {
                    invocation.completed = false;
                }
                return Err(error.into());
            }
            Ok(response)
        };
        let result = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(anyhow::anyhow!("JDBC session cancelled")),
            result = timeout(operation_timeout, invoke) => {
                result.map_err(|_| anyhow::anyhow!("JDBC operation timed out"))?
            }
        };
        payload.zeroize();
        let response = result?;
        if !self.startup_logged.swap(true, Ordering::AcqRel) {
            // A JVM that answers its first request is fully booted, so this is
            // the only place the real cold start cost becomes observable.
            crate::debug_log::info(
                "jdbc",
                format_args!(
                    "JDBC sidecar ready (bundle={}, pid={}, startup_ms={})",
                    self.bundle_id,
                    self.sidecar_pid,
                    self.started_at.elapsed().as_millis()
                ),
            );
        }
        Ok(response)
    }

    async fn shutdown(&self, reason: &str) {
        self.cancellation.cancel();
        {
            let mut process = self.process.lock().await;
            if let Err(error) = process.child.kill().await {
                // The JVM may already have exited on its own, which is harmless
                // for a shutdown path but explains a missing process in logs.
                crate::debug_log::warn(
                    "jdbc",
                    format_args!(
                        "JDBC sidecar kill failed (bundle={}, pid={}, reason={}, error={})",
                        self.bundle_id, self.sidecar_pid, reason, error
                    ),
                );
            }
        }
        crate::debug_log::info(
            "jdbc",
            format_args!(
                "JDBC sidecar stopped (bundle={}, pid={}, reason={})",
                self.bundle_id, self.sidecar_pid, reason
            ),
        );
    }
}

fn jdbc_session_key(
    bundle_path: &Path,
    jdbc_url: &str,
    username: &str,
    password: &str,
    driver_class: &str,
) -> String {
    let mut digest = Sha256::new();
    for value in [
        bundle_path.to_string_lossy().as_ref(),
        jdbc_url,
        username,
        password,
        driver_class,
    ] {
        digest.update(value.as_bytes());
        digest.update([0]);
    }
    format!("jdbc-{:x}", digest.finalize())
}

fn runtime_roots(app: &AppHandle) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(resource_dir) = app.path().resource_dir() {
        roots.push(normalize_java_path(resource_dir));
    }
    if let Ok(executable) = std::env::current_exe() {
        if let Some(parent) = executable.parent() {
            let parent = normalize_java_path(parent.to_path_buf());
            if !roots.iter().any(|root| root == &parent) {
                roots.push(parent);
            }
        }
    }
    roots
}

fn resolve_java_path(path: PathBuf, executable: &str) -> PathBuf {
    if path.is_file() {
        return path;
    }
    path.join("bin").join(executable)
}

#[cfg(windows)]
fn normalize_java_path(path: PathBuf) -> PathBuf {
    let value = path.to_string_lossy();
    if let Some(value) = value.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{value}"));
    }
    if let Some(value) = value.strip_prefix(r"\\?\") {
        return PathBuf::from(value);
    }
    path
}

#[cfg(not(windows))]
fn normalize_java_path(path: PathBuf) -> PathBuf {
    path
}

fn configure_hidden_process(_command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        _command.as_std_mut().creation_flags(0x08000000);
    }
}

fn read_manifest(bundle_path: &Path) -> anyhow::Result<JdbcDriverBundle> {
    let bytes = fs::read(bundle_path.join("manifest.json"))?;
    let bundle = serde_json::from_slice::<JdbcDriverBundle>(&bytes)?;
    if bundle.schema_version != 1 || !valid_bundle_id(&bundle.bundle_id) {
        return Err(anyhow::anyhow!("Unsupported JDBC driver bundle manifest"));
    }
    Ok(bundle)
}

/// Serializes manifest rewrites across threads: several connections on the same
/// bundle may report probes concurrently, and a stale-but-valid manifest must
/// never win over a fresh one mid-write.
static MANIFEST_WRITE_LOCK: StdMutex<()> = StdMutex::new(());

/// Replaces a bundle manifest through a staging file plus rename so a reader
/// never observes a half-written JSON document.
fn write_manifest_atomic(bundle_path: &Path, bundle: &JdbcDriverBundle) -> anyhow::Result<()> {
    let _guard = MANIFEST_WRITE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let manifest = bundle_path.join("manifest.json");
    let staging = bundle_path.join(".manifest-write.tmp");
    let bytes = serde_json::to_vec_pretty(bundle)?;
    // The trailing newline matches what install/import write.
    let mut bytes = bytes;
    bytes.push(b'\n');
    fs::write(&staging, &bytes)?;
    if let Err(error) = fs::rename(&staging, &manifest) {
        let _ = fs::remove_file(&staging);
        return Err(error.into());
    }
    Ok(())
}

fn non_empty(value: String) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value)
    }
}

fn default_driver_source() -> String {
    "maven".to_string()
}

fn validate_display_name(value: &str) -> anyhow::Result<&str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(anyhow::anyhow!(
            "Driver display name must contain between 1 and 80 characters"
        ));
    }
    Ok(value)
}

fn validate_repository_url(value: Option<&str>) -> anyhow::Result<String> {
    let value = value.unwrap_or(MAVEN_CENTRAL).trim();
    if !(value.starts_with("https://") || value.starts_with("http://localhost"))
        || value.chars().count() > 300
        || value.chars().any(|character| {
            character.is_whitespace() || matches!(character, '<' | '>' | '"' | '\'' | '&')
        })
    {
        return Err(anyhow::anyhow!("Maven repository must be an HTTPS URL"));
    }
    Ok(value.trim_end_matches('/').to_string() + "/")
}

fn collect_local_jar_paths(paths: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    let mut output = Vec::new();
    for path in paths {
        if !path.exists() {
            return Err(anyhow::anyhow!(
                "JDBC driver path does not exist: {}",
                path.display()
            ));
        }
        let metadata = fs::symlink_metadata(path)?;
        if metadata.is_file() {
            if is_jar_path(path) {
                output.push(path.clone());
            }
            continue;
        }
        if metadata.is_dir() {
            collect_local_jars_recursive(path, &mut output)?;
        }
    }
    output.sort();
    output.dedup();
    if output.is_empty() {
        return Err(anyhow::anyhow!(
            "No .jar files were found in the selected paths"
        ));
    }
    if output.len() > MAX_LOCAL_DRIVER_FILES {
        return Err(anyhow::anyhow!(
            "Local JDBC driver import contains too many JAR files"
        ));
    }
    Ok(output)
}

fn collect_local_jars_recursive(path: &Path, output: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let entry_path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_file() && is_jar_path(&entry_path) {
            output.push(entry_path);
        } else if file_type.is_dir() {
            collect_local_jars_recursive(&entry_path, output)?;
        }
    }
    Ok(())
}

fn is_jar_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("jar"))
}

fn path_size_bytes(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_file() {
        return metadata.len();
    }
    if !metadata.is_dir() {
        return 0;
    }
    fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| path_size_bytes(&entry.path()))
                .sum()
        })
        .unwrap_or(0)
}

fn process_refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::new().with_cpu().with_memory()
}

fn process_system() -> &'static StdMutex<System> {
    PROCESS_SYSTEM.get_or_init(|| {
        StdMutex::new(System::new_with_specifics(
            RefreshKind::new()
                .with_memory(MemoryRefreshKind::everything())
                // Only so `cpus()` is populated: the list stays empty until a CPU
                // kind is requested, and the per-core to whole-machine conversion
                // below divides by its length. Usage refreshes stay off.
                .with_cpu(CpuRefreshKind::new())
                .with_processes(process_refresh_kind()),
        ))
    })
}

/// `cpu_usage()` counts against a single logical core, so a multi-threaded JVM can
/// sit far above 100%. Dividing by the core count — the same count sysinfo
/// multiplies by on Windows — publishes the share of the whole machine instead,
/// which is what Task Manager reports and what the memory figures beside it mean.
fn snapshot_process_stats(system: &System, pid: u32) -> Option<ProcessStats> {
    let core_count = system.cpus().len().max(1) as f32;
    system
        .process(Pid::from_u32(pid))
        .map(|process| ProcessStats {
            name: process.name().to_string_lossy().into_owned(),
            memory_bytes: process.memory(),
            cpu_percent: process.cpu_usage().max(0.0) / core_count,
        })
}

/// Walk the process tree from this app's PID. JDBC sidecars are excluded (and not
/// expanded) so their descendants stay with the driver rows instead of host usage.
/// Shared WebKit/WebView helper processes whose parent is not this app are left out
/// on purpose — host numbers are a conservative lower bound on those platforms.
fn discover_host_pids(system: &System, sidecar_pids: &HashSet<u32>) -> HashSet<u32> {
    let self_pid = std::process::id();
    let mut children = HashMap::<u32, Vec<u32>>::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent() {
            children
                .entry(parent.as_u32())
                .or_default()
                .push(pid.as_u32());
        }
    }
    let mut host_pids = HashSet::new();
    host_pids.insert(self_pid);
    let mut stack = vec![self_pid];
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children.get(&pid) {
            for child in kids.iter().copied() {
                if sidecar_pids.contains(&child) || !host_pids.insert(child) {
                    continue;
                }
                stack.push(child);
            }
        }
    }
    host_pids
}

/// Verification hashes every driver jar, and the storage poll runs every few
/// seconds. Remember the size and mtime fingerprint of the files that last
/// passed so unchanged bundles skip the full SHA-256 pass, while any
/// modification still forces a fresh verification.
static BUNDLE_VERIFY_CACHE: StdMutex<Option<HashMap<PathBuf, u64>>> = StdMutex::new(None);

fn with_bundle_verify_cache<T>(action: impl FnOnce(&mut HashMap<PathBuf, u64>) -> T) -> T {
    let mut cache = BUNDLE_VERIFY_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    action(cache.get_or_insert_with(HashMap::new))
}

fn verify_bundle_cached(bundle_path: &Path, bundle: &JdbcDriverBundle) -> bool {
    let Some(fingerprint) = bundle_fingerprint(bundle_path, &bundle.files) else {
        return false;
    };
    if with_bundle_verify_cache(|cache| cache.get(bundle_path).copied()) == Some(fingerprint) {
        return true;
    }
    // Hash without holding the lock: verification reads every jar.
    if verify_bundle_files(bundle_path, bundle).is_err() {
        with_bundle_verify_cache(|cache| cache.remove(bundle_path));
        return false;
    }
    with_bundle_verify_cache(|cache| cache.insert(bundle_path.to_path_buf(), fingerprint));
    true
}

fn bundle_fingerprint(bundle_path: &Path, files: &[JdbcDriverFile]) -> Option<u64> {
    let mut hasher = Sha256::new();
    for file in files {
        let path = bundle_path.join("jars").join(&file.name);
        let metadata = fs::symlink_metadata(&path).ok()?;
        let modified = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        hasher.update(file.name.as_bytes());
        hasher.update(metadata.len().to_le_bytes());
        hasher.update(modified.as_nanos().to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut fingerprint = [0_u8; 8];
    fingerprint.copy_from_slice(&digest[..8]);
    Some(u64::from_le_bytes(fingerprint))
}

fn verify_bundle_files(bundle_path: &Path, bundle: &JdbcDriverBundle) -> anyhow::Result<()> {
    if bundle.files.is_empty() {
        return Err(anyhow::anyhow!(
            "JDBC driver bundle contains no driver files"
        ));
    }

    let mut total_size = 0_u64;
    let mut expected_files = HashSet::with_capacity(bundle.files.len());
    for file in &bundle.files {
        if file.name.is_empty() || file.name.contains('/') || file.name.contains('\\') {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle contains an invalid file name"
            ));
        }
        if !expected_files.insert(file.name.as_str()) {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle manifest contains duplicate files"
            ));
        }
        let path = bundle_path.join("jars").join(&file.name);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| anyhow::anyhow!("JDBC driver bundle is missing file {}", file.name))?;
        if !metadata.is_file() || metadata.len() != file.size {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle file {} has an unexpected size",
                file.name
            ));
        }
        let actual_sha256 = sha256_file(&path)?;
        if !actual_sha256.eq_ignore_ascii_case(&file.sha256) {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle file {} failed SHA-256 verification",
                file.name
            ));
        }
        total_size = total_size.saturating_add(metadata.len());
    }
    let jars_directory = bundle_path.join("jars");
    for entry in fs::read_dir(&jars_directory)
        .map_err(|_| anyhow::anyhow!("JDBC driver bundle does not contain a jars directory"))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle contains an unexpected directory entry"
            ));
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !expected_files.remove(name.as_str()) {
            return Err(anyhow::anyhow!(
                "JDBC driver bundle contains an unlisted file"
            ));
        }
    }
    if !expected_files.is_empty() {
        return Err(anyhow::anyhow!(
            "JDBC driver bundle is missing a manifest file"
        ));
    }
    if total_size != bundle.total_size {
        return Err(anyhow::anyhow!(
            "JDBC driver bundle total size does not match its manifest"
        ));
    }
    Ok(())
}

fn valid_bundle_id(bundle_id: &str) -> bool {
    Uuid::parse_str(bundle_id).is_ok() && bundle_id.len() == 36
}

fn valid_maven_coordinate(coordinate: &str) -> bool {
    Regex::new(r"^[A-Za-z0-9_.-]+:[A-Za-z0-9_.-]+:[A-Za-z0-9_.-]+$")
        .expect("valid Maven coordinate regex")
        .is_match(coordinate)
}

fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn required<'a>(value: Option<&'a str>, field: &str) -> anyhow::Result<&'a str> {
    value
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("{field} is required"))
}

fn query_timeout(config: &ConnectionConfig) -> Duration {
    Duration::from_millis(config.query_timeout_ms.clamp(500, 60_000))
}

fn validate_identifier(value: &str) -> anyhow::Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '$' | '-')
        })
    {
        return Err(anyhow::anyhow!("invalid table identifier"));
    }
    Ok(())
}

fn sanitize_runtime_text(value: &str) -> String {
    value
        .chars()
        .filter(|value| !value.is_control())
        .take(160)
        .collect::<String>()
}
