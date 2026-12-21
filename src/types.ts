export type DatabaseType = "sqlite" | "mysql" | "postgres" | "jdbc";

export interface ServerConfig {
  host: string;
  port: number;
  plugin_port: number;
  require_token: boolean;
  token?: string | null;
}

export interface WriteTable {
  schema: string;
  table: string;
  target_id?: string | null;
}

export interface WriteSchema { name: string; }

export interface WriteTarget extends WriteTable {
  target_id: string;
  operations: WriteOperation[];
  reason_code?: string | null;
  reason?: string | null;
  reason_detail?: string | null;
}

export interface WriteGrantInput {
  token_id: string;
  insert: boolean;
  update: boolean;
  delete: boolean;
}

export interface ConnectionConfig {
  id: string;
  name: string;
  type: DatabaseType;
  enabled: boolean;
  write_enabled: boolean;
  write_tables: WriteTable[];
  database: string;
  host?: string | null;
  port?: number | null;
  username?: string | null;
  credential_ref?: string | null;
  ssl_mode?: string | null;
  jdbc_bundle_id?: string | null;
  jdbc_url?: string | null;
  jdbc_driver_class?: string | null;
  max_rows: number;
  query_timeout_ms: number;
  max_connections: number;
  max_result_bytes: number;
}

export interface SettingsConfig {
  audit_retention_days: number;
  audit_redact_sql_literals: boolean;
  auto_check_updates: boolean;
  github_acceleration: boolean;
  auto_start_mcp: boolean;
  auto_run_mcp: boolean;
  auto_lightweight_mode: boolean;
  mcp_activity_effects: boolean;
  language: string;
  jdbc_java_home?: string | null;
  auto_circuit_breaker: boolean;
  auto_circuit_breaker_window_minutes: number;
  auto_circuit_breaker_threshold: number;
  security_alert_popup_enabled: boolean;
  debug_logging_enabled: boolean;
}

export interface MainNavigationPayload {
  view: "audit" | "access";
  audit_id?: string | null;
  token_id?: string | null;
}

export interface ToolConfig {
  name: string;
  enabled: boolean;
}

export interface AppConfig {
  version: number;
  onboarding_pending: boolean;
  server: ServerConfig;
  settings: SettingsConfig;
  tools: ToolConfig[];
  connections: ConnectionConfig[];
}

export type AuditStatus = "allowed" | "denied" | "error" | "timeout" | "truncated";

export interface AuditEvent {
  id: string;
  timestamp: string;
  connection_id?: string | null;
  connection_name?: string | null;
  tool: string;
  status: AuditStatus;
  reason?: string | null;
  elapsed_ms?: number | null;
  row_count?: number | null;
  sql?: string | null;
  token_id?: string | null;
  access_source: "token" | "unauthenticated" | "legacy" | "system" | "plugin_api";
  token_name?: string | null;
  token_deleted: boolean;
  token_enabled: boolean;
  request_id?: string | null;
  operation?: WriteOperation | null;
  schema?: string | null;
  table?: string | null;
  reason_code?: string | null;
  /** Agent-supplied business reason. Untrusted text; display only. */
  request_reason?: string | null;
  write_status?: WriteOperationStatus | null;
  revision?: number | null;
  updated_at?: string | null;
  stage?: string | null;
  outcome_unknown?: boolean | null;
}

export interface ServerStatus {
  running: boolean;
  endpoint: string;
  started_at?: string | null;
}

export interface AccessTokenInfo {
  id: string;
  name: string;
  enabled: boolean;
  created_at: string;
  updated_at: string;
  last_used_at?: string | null;
  denied_connections: string[];
  denied_tools: string[];
  write_grants: Array<{ connection_id: string; operation: WriteOperation }>;
}

export interface PluginGrant {
  id: string;
  agent_name: string;
  plugin_name: string;
  plugin_version: string;
  agent_version: string | null;
  expires_at: string;
  status: "active" | "paused" | "expired" | "awaiting_activation";
  denied_connections: string[];
  denied_tools: string[];
  logs_allowed: boolean;
  write_grants: Record<string, WriteOperation[]>;
}

export type PluginGrantUpdate =
  | { action: "delete" }
  | { action: "rename"; name: string }
  | { action: "set_enabled"; enabled: boolean }
  | { action: "set_connection"; connection_id: string; allowed: boolean }
  | { action: "set_tool"; tool_name: string; allowed: boolean }
  | { action: "set_logs"; allowed: boolean }
  | { action: "set_write"; connection_id: string; operation: WriteOperation; allowed: boolean };

export type WriteOperation = "insert" | "update" | "delete";
export type WriteOperationStatus = "pending" | "rejected" | "expired" | "cancelled" | "executing" | "committing" | "committed" | "rolled_back" | "failed" | "unknown";

/** Summary only. Values are delivered exclusively to the native approval window. */
export interface WriteStatus {
  request_id: string;
  connection_id: string;
  token_id?: string | null;
  operation: WriteOperation;
  schema: string;
  table: string;
  status: WriteOperationStatus;
  created_at: string;
  expires_at: string;
  revision: number;
  affected_rows?: number | null;
  error_code?: string | null;
  error_message?: string | null;
}

export type WriteValue =
  | { type: "null" }
  | { type: "boolean"; value: boolean }
  | { type: "number"; value: string }
  | { type: "text"; value: string };

export interface WriteChange {
  column: string;
  before: WriteValue | null;
  after: WriteValue;
}

/** A column the database fills in itself, shown to the approver. */
export interface WriteNote {
  column: string;
  code: "uses_default" | "auto_generated";
}

export interface WriteApprovalDto {
  request: WriteStatus;
  connection_name: string;
  token_name: string;
  primary_key: Record<string, WriteValue>;
  changes: WriteChange[];
  sql: string;
  reason?: string | null;
  language: string;
  notes?: WriteNote[];
  warnings?: string[];
}

export interface AccessTokenSecretResult {
  token_id: string;
  secret: string;
}

export interface AppUpdateInfo {
  version: string;
  current_version: string;
  date?: string | null;
  body?: string | null;
}

export interface AppSnapshot {
  version: number;
  config: AppConfig;
  server_status: ServerStatus;
  emergency_disconnect: boolean;
  audit_events: AuditEvent[];
  tools: McpToolInfo[];
  updater_enabled: boolean;
  startup_error?: string | null;
  auto_start_status: "enabled" | "disabled" | "requires_approval" | "unknown";
  audit_migration: AuditMigrationState;
  access_tokens: AccessTokenInfo[];
  pending_write_approvals: number;
}

/** Why the persisted configuration could not be read. Mirrors the Rust
 * `ConfigLoadFailure`; the workspace is replaced by a recovery screen while
 * this is present. */
export interface ConfigLoadFailure {
  message: string;
  path: string;
}

export interface BootStatus {
  config_error?: ConfigLoadFailure | null;
  onboarding_pending: boolean;
}

export interface ResetOutcome {
  backup_path?: string | null;
}

export type AuditMigrationPhase = "reading_legacy_file" | "preparing_database" | "importing_events" | "committing" | "finalizing";
export type AuditMigrationState =
  | { status: "ready" }
  | { status: "migrating"; phase: AuditMigrationPhase; processed: number; total: number }
  | { status: "failed"; reason: string };

export interface McpToolInfo {
  name: string;
  description: string;
  enabled: boolean;
}

export interface ConnectionInput {
  connection: ConnectionConfig;
  password?: string | null;
  clear_password?: boolean;
}

export interface ImportConnectionsResult {
  snapshot: AppSnapshot;
  imported_count: number;
  skipped_count: number;
}

export interface ConnectionFileInspection {
  encrypted: boolean;
  exported_at: string | null;
}

export interface JdbcDriverFile {
  name: string;
  size: number;
  sha256: string;
}

/** Native driver capability probe persisted in the bundle manifest after a
 * successful test connection or query. Absent until the first probe. */
export interface JdbcDriverCapabilities {
  read_only: boolean | null;
  query_timeout: boolean | null;
  probed_at: string;
  driver_name?: string | null;
  driver_version?: string | null;
  database_product?: string | null;
}

export interface JdbcDriverBundle {
  schema_version: number;
  bundle_id: string;
  display_name: string;
  maven_coordinate: string;
  repository_url: string;
  installed_at: string;
  driver_classes: string[];
  files: JdbcDriverFile[];
  total_size: number;
  source?: "maven" | "local" | string;
  capabilities?: JdbcDriverCapabilities | null;
}

export interface JdbcRuntimeStatus {
  available: boolean;
  source: "managed" | "embedded" | "external" | "unavailable" | string;
  target: string;
  java_version?: string | null;
  managed_version?: string | null;
  update_available?: string | null;
  sidecar_available: boolean;
}

export interface JdbcRuntimeInstallProgress {
  phase: "preparing" | "downloading" | "verifying" | "extracting" | "finalizing";
  downloaded_bytes: number;
  total_bytes?: number | null;
  progress?: number | null;
}

export interface JdbcStatus {
  runtime: JdbcRuntimeStatus;
  drivers: JdbcDriverBundle[];
}

export type JdbcInstallOperation = "install" | "import";
export type JdbcInstallPhase = "preparing" | "downloading" | "copying" | "verifying" | "inspecting" | "finalizing";

export interface JdbcInstallProgress {
  operation: JdbcInstallOperation;
  phase: JdbcInstallPhase;
  progress: number | null;
}

export interface InstallJdbcDriverInput {
  display_name: string;
  maven_coordinate: string;
  repository_url?: string;
}

export interface ImportJdbcDriverInput {
  display_name: string;
  paths: string[];
}

export interface JdbcStorageItem {
  id: string;
  label: string;
  path: string;
  bytes: number;
}

export interface JdbcDriverRuntimeInfo {
  bundle_id: string;
  display_name: string;
  status: string;
  health: string;
  process_count: number;
  memory_bytes: number;
  cpu_percent: number;
}

export interface ProcessUsageInfo {
  pid: number;
  name: string;
  memory_bytes: number;
  cpu_percent: number;
}

export interface AppHostRuntimeInfo {
  process_count: number;
  memory_bytes: number;
  cpu_percent: number;
  processes: ProcessUsageInfo[];
}

export interface JdbcStorageStatus {
  storage_root: string;
  total_bytes: number;
  items: JdbcStorageItem[];
  runtimes: JdbcDriverRuntimeInfo[];
  host: AppHostRuntimeInfo;
  system_memory_bytes: number;
  system_used_memory_bytes: number;
  maven_cache_bytes: number;
  managed_runtime_old_bytes: number;
}

export interface JdbcCacheSelection {
  maven: boolean;
  old_runtimes: boolean;
  debug_logs: boolean;
}

export interface ConnectionDiagnostics {
  id: string;
  name: string;
  database_type: DatabaseType;
  host?: string | null;
  port?: number | null;
  database: string;
  username?: string | null;
  ssl_mode?: string | null;
  credential_ref_present: boolean;
  credential_state: "not_required" | "not_saved" | "saved_empty" | "saved" | "missing_in_vault" | "vault_error" | string;
  query_timeout_ms: number;
  max_connections: number;
  hint?: string | null;
}

export interface PolicyCheckResult {
  allowed: boolean;
  reason: string;
  rewritten_sql?: string | null;
}
