import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import type {
  AccessTokenInfo,
  AccessTokenSecretResult,
  AppSnapshot,
  AppUpdateInfo,
  BootStatus,
  ConnectionDiagnostics,
  ConnectionFileInspection,
  ConnectionInput,
  DatabaseType,
  ImportConnectionsResult,
  ImportJdbcDriverInput,
  InstallJdbcDriverInput,
  JdbcDriverBundle,
  JdbcCacheSelection,
  JdbcStatus,
  JdbcStorageStatus,
  MainNavigationPayload,
  McpToolInfo,
  PluginGrant,
  PluginGrantUpdate,
  PolicyCheckResult,
  ResetOutcome,
  ServerConfig,
  SettingsConfig,
  WriteApprovalDto,
  WriteOperation,
  WriteSchema,
  WriteTarget,
  WriteGrantInput,
  WriteTable,
  WriteStatus
} from "../types";
import { formatMessage, messages, type Locale } from "../i18n";
import { isWriteTool } from "../write-i18n";
import { systemTheme } from "../app/theme";
import { mockWriteSchemas, mockWriteTables } from "./write-mock";

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
const previewText = messages["zh-CN"].api;
const previewOnboardingKey = "datanexa.preview.onboarding-finished";
const previewOnboarding = !isTauri && typeof window !== "undefined"
  && new URLSearchParams(window.location.search).get("onboarding") === "1"
  && window.sessionStorage.getItem(previewOnboardingKey) !== "1";

const mockTools: McpToolInfo[] = [
  {
    name: "datanexa_list_connections",
    description: "List enabled local readonly database connections.",
    enabled: true
  },
  {
    name: "datanexa_get_schema",
    description: "List tables and views for a connection.",
    enabled: true
  },
  {
    name: "datanexa_describe_table",
    description: "Describe columns for a safe table identifier.",
    enabled: true
  },
  {
    name: "datanexa_sample_rows",
    description: "Read a small bounded sample from a table.",
    enabled: true
  },
  {
    name: "datanexa_execute_readonly_sql",
    description: "Execute a single read-only SELECT/WITH/EXPLAIN statement after policy validation.",
    enabled: true
  },
  {
    name: "datanexa_explain_sql",
    description: "Run EXPLAIN for a read-only SQL statement.",
    enabled: true
  },
  {
    name: "datanexa_policy_check",
    description: "Validate SQL against DataNexa read-only policy without executing it.",
    enabled: true
  },
  {
    name: "datanexa_submit_write",
    description: "Submit a structured restricted write for local user approval.",
    enabled: false
  },
  {
    name: "datanexa_list_write_targets",
    description: "Read the configured write targets available to the current authenticated token.",
    enabled: false
  },
  {
    name: "datanexa_get_write_status",
    description: "Read a write request status summary for the current token.",
    enabled: false
  }
];

const mockSnapshot: AppSnapshot = {
  version: 0,
  emergency_disconnect: false,
  updater_enabled: false,
  startup_error: null,
  auto_start_status: "disabled",
  audit_migration: { status: "ready" },
  access_tokens: [{ id: "preview-token", name: "Codex", enabled: true, created_at: new Date().toISOString(), updated_at: new Date().toISOString(), last_used_at: new Date().toISOString(), denied_connections: [], denied_tools: [], write_grants: [{ connection_id: "local_mysql", operation: "update" }] }],
  pending_write_approvals: 0,
  config: {
    version: 1,
    onboarding_pending: previewOnboarding,
    server: {
      host: "127.0.0.1",
      port: 17321,
      plugin_port: 17432,
      require_token: true,
      token: null
    },
    settings: {
      audit_retention_days: 7,
      audit_redact_sql_literals: false,
      auto_check_updates: true,
      github_acceleration: false,
      auto_start_mcp: false,
      auto_run_mcp: false,
      auto_lightweight_mode: false,
      mcp_activity_effects: true,
      language: "",
      jdbc_java_home: null,
      auto_circuit_breaker: false,
      auto_circuit_breaker_window_minutes: 10,
      auto_circuit_breaker_threshold: 5,
      security_alert_popup_enabled: true,
      debug_logging_enabled: false
    },
    tools: mockTools.map(({ name, enabled }) => ({ name, enabled })),
    connections: [
      {
        id: "oracle_reporting_jdbc",
        name: "Oracle Reporting (JDBC)",
        type: "jdbc",
        enabled: true,
        database: "",
        host: null,
        port: null,
        username: "readonly_user",
        credential_ref: "vault://oracle_reporting_jdbc",
        ssl_mode: null,
        jdbc_bundle_id: "00000000-0000-4000-8000-000000000021",
        jdbc_url: "jdbc:oracle:thin:@//analytics-db.example.test:1521/analytics?ssl_server_dn_match=true&oracle.net.keepAlive=true",
        jdbc_driver_class: "oracle.jdbc.OracleDriver",
        write_enabled: false,
        write_tables: [],
        max_rows: 300,
        query_timeout_ms: 8000,
        max_connections: 1,
        max_result_bytes: 1048576
      },
      {
        id: "local_mysql",
        name: "MySQL Local",
        type: "mysql",
        enabled: true,
        host: "localhost",
        port: 3306,
        database: "sales_db",
        username: "readonly_user",
        credential_ref: "vault://local_mysql",
        ssl_mode: "prefer",
        write_enabled: true,
        write_tables: [{ schema: "demo_workspace", table: "demo_orders" }],
        max_rows: 500,
        query_timeout_ms: 8000,
        max_connections: 1,
        max_result_bytes: 1048576
      },
      {
        id: "prod_readonly_pg",
        name: "PostgreSQL Prod",
        type: "postgres",
        enabled: false,
        host: "127.0.0.1",
        port: 5432,
        database: "analytics",
        username: "readonly_user",
        credential_ref: "vault://prod_readonly_pg",
        ssl_mode: "require",
        write_enabled: false,
        write_tables: [],
        max_rows: 200,
        query_timeout_ms: 5000,
        max_connections: 2,
        max_result_bytes: 1048576
      }
    ]
  },
  tools: mockTools,
  server_status: {
    running: false,
    endpoint: "http://127.0.0.1:17321/mcp",
    started_at: null
  },
  audit_events: [
    {
      id: "preview-1",
      timestamp: new Date().toISOString(),
      connection_id: "local_mysql",
      connection_name: "Local MySQL",
      tool: "datanexa_execute_readonly_sql",
      status: "allowed",
      reason: null,
      elapsed_ms: 12,
      row_count: 10,
      sql: "SELECT product_code, warehouse_code, stock_on_hand, reserved_quantity, available_quantity, reorder_threshold, last_counted_at FROM demo_inventory WHERE warehouse_code = 'DEMO-WH' AND available_quantity < reorder_threshold ORDER BY available_quantity ASC, product_code ASC LIMIT 10",
      access_source: "token",
      token_id: "preview-token",
      token_name: "Codex",
      token_deleted: false,
      token_enabled: true
    }
  ]
};

let mockPluginGrants: PluginGrant[] = import.meta.env.DEV && !isTauri ? [{
  id: "plugin:preview-sample",
  agent_name: "Sample Agent",
  plugin_name: "Example Database Plugin",
  plugin_version: "0.2.2",
  agent_version: "1.0.0",
  expires_at: new Date(Date.now() + 30 * 24 * 60 * 60 * 1000).toISOString(),
  status: "active",
  denied_connections: [],
  denied_tools: [],
  logs_allowed: true,
  write_grants: { local_mysql: ["insert"] }
}] : [];

const mockJdbcStatus: JdbcStatus = {
  runtime: {
    available: true,
    source: "managed",
    target: "macos-aarch64",
    java_version: "openjdk version \"21\"",
    managed_version: "21.0.8+9",
    update_available: null,
    sidecar_available: true
  },
  drivers: [
    {
      schema_version: 1,
      bundle_id: "00000000-0000-4000-8000-000000000021",
      display_name: "Oracle JDBC",
      maven_coordinate: "com.oracle.database.jdbc:ojdbc11:23.4.0.24.05",
      repository_url: "https://repo.maven.apache.org/maven2/",
      installed_at: "2026-08-22T09:15:00.000Z",
      driver_classes: ["oracle.jdbc.OracleDriver"],
      files: [],
      total_size: 4.2 * 1024 * 1024,
      source: "maven",
      capabilities: {
        read_only: true,
        query_timeout: true,
        probed_at: "2026-10-12T09:30:00.000Z",
        driver_name: "Oracle JDBC driver",
        driver_version: "23.4.0.24.05",
        database_product: "Oracle"
      }
    },
    {
      schema_version: 1,
      bundle_id: "00000000-0000-4000-8000-000000000022",
      display_name: "PostgreSQL JDBC",
      maven_coordinate: "org.postgresql:postgresql:42.7.7",
      repository_url: "https://repo.maven.aliyun.com/repository/public",
      installed_at: "2026-08-24T14:30:00.000Z",
      driver_classes: ["org.postgresql.Driver"],
      files: [],
      total_size: 2.4 * 1024 * 1024,
      source: "maven",
      capabilities: null
    }
  ]
};

const mockJdbcStorageStatus: JdbcStorageStatus = {
  storage_root: "Preview",
  total_bytes: 6.6 * 1024 * 1024 + 892 * 1024 + 44 * 1024 + 3 * 1024 + 128 * 1024,
  items: [
    { id: "drivers", label: "JDBC drivers", path: "Preview/jdbc-drivers", bytes: 6.6 * 1024 * 1024 },
    { id: "maven", label: "Maven repository", path: "Preview/maven-repository", bytes: 0 },
    { id: "audit", label: "Audit database", path: "Preview/audit.db", bytes: 892 * 1024 },
    { id: "access", label: "Access control", path: "Preview/access-control.db", bytes: 44 * 1024 },
    { id: "config", label: "Configuration", path: "Preview/config.toml", bytes: 3 * 1024 },
    { id: "logs", label: "Debug logs", path: "Preview/logs", bytes: 128 * 1024 }
  ],
  runtimes: [
    { bundle_id: "00000000-0000-4000-8000-000000000021", display_name: "Oracle JDBC", status: "running", health: "healthy", process_count: 1, memory_bytes: 87.9 * 1024 * 1024, cpu_percent: 0.4 },
    { bundle_id: "00000000-0000-4000-8000-000000000022", display_name: "PostgreSQL JDBC", status: "stopped", health: "stopped", process_count: 0, memory_bytes: 0, cpu_percent: 0 }
  ],
  host: {
    process_count: 3,
    memory_bytes: 214 * 1024 * 1024,
    cpu_percent: 1.2,
    processes: [
      { pid: 4242, name: "DataNexa", memory_bytes: 128 * 1024 * 1024, cpu_percent: 0.6 },
      { pid: 4243, name: "DataNexa WebView", memory_bytes: 62 * 1024 * 1024, cpu_percent: 0.4 },
      { pid: 4244, name: "DataNexa GPU", memory_bytes: 24 * 1024 * 1024, cpu_percent: 0.2 }
    ]
  },
  system_memory_bytes: 16 * 1024 * 1024 * 1024,
  system_used_memory_bytes: 6.5 * 1024 * 1024 * 1024,
  maven_cache_bytes: 0,
  managed_runtime_old_bytes: 0
};

function getMockJdbcStorageStatus(): JdbcStorageStatus {
  const seconds = Date.now() / 1000;
  const pulse = Math.sin(seconds * 0.8) * 2.8 + Math.sin(seconds * 0.23) * 1.4;
  const hostPulse = Math.sin(seconds * 0.55) * 1.6 + Math.sin(seconds * 0.17) * 0.9;
  const oracleCpu = Math.max(0.2, Math.min(6, Number((2.8 + pulse).toFixed(2))));
  const hostCpu = Math.max(0.3, Math.min(5, Number((1.6 + hostPulse).toFixed(2))));
  const hostProcesses = mockJdbcStorageStatus.host.processes.map((process, index) => {
    const weight = [0.5, 0.3, 0.2][index] ?? 0.2;
    return {
      ...process,
      cpu_percent: Number((hostCpu * weight).toFixed(2)),
      memory_bytes: Math.round(process.memory_bytes * (1 + hostPulse * 0.01))
    };
  });
  return {
    ...mockJdbcStorageStatus,
    runtimes: mockJdbcStorageStatus.runtimes.map((runtime) => (
      runtime.bundle_id === "00000000-0000-4000-8000-000000000021"
        ? { ...runtime, cpu_percent: oracleCpu }
        : { ...runtime }
    )),
    host: {
      ...mockJdbcStorageStatus.host,
      cpu_percent: hostCpu,
      memory_bytes: hostProcesses.reduce((total, process) => total + process.memory_bytes, 0),
      processes: hostProcesses
    }
  };
}

let previewSnapshotVersion = 0;

/** Browser preview only: `?boot-error=1` renders the recovery screen without a
 * corrupt file on disk, so the layout can be inspected during development. */
const previewBootError = (() => {
  if (typeof window === "undefined") return false;
  return new URLSearchParams(window.location.search).get("boot-error") === "1";
})();

const mockBootStatus: BootStatus = previewBootError
  ? {
      config_error: {
        message: "TOML parse error at line 4, column 1: expected `=`, found `is`",
        path: "Preview/config.toml"
      },
      onboarding_pending: false
    }
  : { config_error: null, onboarding_pending: previewOnboarding };

function normalizeSnapshot(snapshot: AppSnapshot): AppSnapshot {
  return {
    ...snapshot,
    // Native audit records contain safe diagnostic summaries; write SQL is
    // excluded by the backend. Preserve reasons, error codes and SQLSTATE.
    access_tokens: snapshot.access_tokens.map((token) => ({ ...token, write_grants: token.write_grants ?? [] })),
    config: {
      ...snapshot.config,
      connections: snapshot.config.connections.map((connection) => ({
        ...connection,
        write_enabled: connection.write_enabled ?? false,
        write_tables: connection.write_tables ?? []
      }))
    }
  };
}

function normalizeResponse<T>(response: T): T {
  if (typeof response !== "object" || response === null) return response;
  if ("config" in response && "version" in response) return normalizeSnapshot(response as unknown as AppSnapshot) as T;
  if ("snapshot" in response) return { ...response, snapshot: normalizeSnapshot(response.snapshot as AppSnapshot) };
  return response;
}

function updateMockPluginGrant(id: string, update: PluginGrantUpdate) {
  const grant = mockPluginGrants.find((item) => item.id === id);
  if (!grant) throw new Error("not_found");
  const setMembers = <T>(current: T[], values: T[], present: boolean) => [
    ...current.filter((value) => !values.includes(value)),
    ...(present ? values : [])
  ];
  const next = { ...grant };
  switch (update.action) {
    case "delete":
      mockPluginGrants = mockPluginGrants.filter((item) => item.id !== id);
      return;
    case "rename":
      next.plugin_name = update.name.trim();
      if (!next.plugin_name || [...next.plugin_name].length > 80 || /[\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u.test(next.plugin_name)) throw new Error("invalid_request");
      break;
    case "set_enabled":
      if (grant.status === "expired" || grant.status === "awaiting_activation") throw new Error("permission_denied");
      next.status = update.enabled ? "active" : "paused";
      break;
    case "set_connection":
      next.denied_connections = setMembers(grant.denied_connections, [update.connection_id], !update.allowed);
      break;
    case "set_tool": {
      const names = isWriteTool(update.tool_name)
        ? mockSnapshot.tools.filter((tool) => isWriteTool(tool.name)).map((tool) => tool.name)
        : [update.tool_name];
      next.denied_tools = setMembers(grant.denied_tools, names, !update.allowed);
      break;
    }
    case "set_logs":
      next.logs_allowed = update.allowed;
      break;
    case "set_write": {
      const { connection_id, operation, allowed } = update;
      const operations = setMembers(grant.write_grants[connection_id] ?? [], [operation], allowed);
      next.write_grants = { ...grant.write_grants };
      if (operations.length > 0) next.write_grants[connection_id] = operations;
      else delete next.write_grants[connection_id];
      break;
    }
  }
  mockPluginGrants = mockPluginGrants.map((item) => item.id === id ? next : item);
}

function applyMockMutation<T>(name: string, args: Record<string, unknown> | undefined, fallback: T): T {
  const input = args ?? {};
  const changeToken = (update: (token: AccessTokenInfo) => AccessTokenInfo) => {
    mockSnapshot.access_tokens = mockSnapshot.access_tokens.map((token) => token.id === (input.id ?? input.tokenId)
      ? { ...update(token), updated_at: new Date().toISOString() } : token);
  };
  switch (name) {
    case "create_access_token": {
      const id = crypto.randomUUID();
      const now = new Date().toISOString();
      mockSnapshot.access_tokens = [...mockSnapshot.access_tokens, { id, name: String(input.name), enabled: true, created_at: now, updated_at: now, denied_connections: [], denied_tools: [], write_grants: [] }];
      return { token_id: id, secret: "preview-only-secret" } as T;
    }
    case "update_plugin_grant": updateMockPluginGrant(String(input.id), input.update as PluginGrantUpdate); break;
    case "rename_access_token": changeToken((token) => ({ ...token, name: String(input.name) })); break;
    case "set_access_token_enabled": changeToken((token) => ({ ...token, enabled: Boolean(input.enabled) })); break;
    case "rotate_access_token": changeToken((token) => token); break;
    case "delete_access_token": mockSnapshot.access_tokens = mockSnapshot.access_tokens.filter((token) => token.id !== input.id); break;
    case "set_token_connection_allowed":
      changeToken((token) => ({ ...token, denied_connections: input.allowed ? token.denied_connections.filter((id) => id !== input.connectionId) : [...new Set([...token.denied_connections, String(input.connectionId)])] }));
      break;
    case "set_token_tool_allowed": {
      // The restricted-write tools flip as one group at the token level too,
      // mirroring the backend rule in access_control::set_tool_allowed.
      const toolName = String(input.toolName);
      const names = isWriteTool(toolName)
        ? mockSnapshot.tools.filter((tool) => isWriteTool(tool.name)).map((tool) => tool.name)
        : [toolName];
      changeToken((token) => ({ ...token, denied_tools: input.allowed ? token.denied_tools.filter((tool) => !names.includes(tool)) : [...new Set([...token.denied_tools, ...names])] }));
      break;
    }
    case "set_token_write_allowed":
      changeToken((token) => {
        const grants = token.write_grants.filter((grant) => grant.connection_id !== input.connectionId || grant.operation !== input.operation);
        return { ...token, write_grants: input.allowed ? [...grants, { connection_id: String(input.connectionId), operation: input.operation as WriteOperation }] : grants };
      });
      break;
    case "save_write_configuration": {
      const grants = input.grants as WriteGrantInput[];
      mockSnapshot.config = { ...mockSnapshot.config, connections: mockSnapshot.config.connections.map((connection) => connection.id === input.connectionId
        ? { ...connection, write_enabled: Boolean(input.enabled), write_tables: (input.tables as WriteTable[]).map((table) => ({ ...table })) } : connection) };
      mockSnapshot.access_tokens = mockSnapshot.access_tokens.map((token) => {
        const grant = grants.find((entry) => entry.token_id === token.id);
        if (!grant) return token;
        const remaining = token.write_grants.filter((entry) => entry.connection_id !== input.connectionId);
        const added = (["insert", "update", "delete"] as const).filter((operation) => grant[operation]).map((operation) => ({ connection_id: String(input.connectionId), operation }));
        return { ...token, write_grants: [...remaining, ...added], updated_at: new Date().toISOString() };
      });
      break;
    }
    case "save_server_config": mockSnapshot.config = { ...mockSnapshot.config, server: input.server as ServerConfig }; break;
    case "preview_connection_write_impact": {
      const payload = input.input as ConnectionInput;
      const previous = mockSnapshot.config.connections.find((connection) => connection.id === payload.connection.id);
      if (!previous) return false as T;
      const hasWriteConfig = previous.write_tables.length > 0 || mockSnapshot.access_tokens.some((token) => token.write_grants.some((grant) => grant.connection_id === previous.id));
      if (!hasWriteConfig) return false as T;
      const next = payload.connection;
      return (previous.type !== next.type
        || previous.database !== next.database
        || (previous.host ?? null) !== (next.host ?? null)
        || (previous.port ?? null) !== (next.port ?? null)
        || (previous.username ?? null) !== (next.username ?? null)
        || (previous.ssl_mode ?? null) !== (next.ssl_mode ?? null)
        || (payload.password ?? "").length > 0
        || Boolean(payload.clear_password && previous.credential_ref != null)) as T;
    }
    case "upsert_connection": {
      const payload = input.input as ConnectionInput;
      const connection = payload.connection;
      const previous = mockSnapshot.config.connections.find((item) => item.id === connection.id);
      const hasWriteConfig = previous != null && (previous.write_tables.length > 0 || mockSnapshot.access_tokens.some((token) => token.write_grants.some((grant) => grant.connection_id === previous.id)));
      const revokes = hasWriteConfig && previous != null && (previous.type !== connection.type
        || previous.database !== connection.database
        || (previous.host ?? null) !== (connection.host ?? null)
        || (previous.port ?? null) !== (connection.port ?? null)
        || (previous.username ?? null) !== (connection.username ?? null)
        || (previous.ssl_mode ?? null) !== (connection.ssl_mode ?? null)
        || (payload.password ?? "").length > 0
        || Boolean(payload.clear_password && previous.credential_ref != null));
      const saved = revokes ? { ...connection, write_enabled: false, write_tables: [] } : { ...connection };
      mockSnapshot.config = { ...mockSnapshot.config, connections: previous ? mockSnapshot.config.connections.map((item) => item.id === connection.id ? saved : item) : [...mockSnapshot.config.connections, saved] };
      if (revokes) mockSnapshot.access_tokens = mockSnapshot.access_tokens.map((token) => ({ ...token, write_grants: token.write_grants.filter((grant) => grant.connection_id !== connection.id) }));
      break;
    }
    case "delete_connection": mockSnapshot.config = { ...mockSnapshot.config, connections: mockSnapshot.config.connections.filter((connection) => connection.id !== input.id) }; break;
    case "retry_audit_migration":
    case "clear_legacy_audit_log": mockSnapshot.audit_migration = { status: "ready" }; break;
  }
  // Every snapshot mutation is persisted before the next preview poll.
  if (typeof fallback === "object" && fallback !== null && "config" in fallback && "version" in fallback) {
    Object.assign(mockSnapshot, fallback);
    return { ...mockSnapshot } as T;
  }
  return fallback;
}

async function command<T>(name: string, args?: Record<string, unknown>, fallback?: T): Promise<T> {
  if (!isTauri) {
    if (fallback === undefined) {
      throw new Error(formatMessage(previewText.desktopOnly, { name }));
    }
    // Version the captured preview response before simulating transport latency.
    let response = applyMockMutation(name, args, fallback);
    if (typeof response === "object" && response !== null && "version" in response && "config" in response) {
      response = { ...response, version: ++previewSnapshotVersion };
    } else if (typeof response === "object" && response !== null && "snapshot" in response) {
      response = { ...response, snapshot: { ...(response.snapshot as AppSnapshot), version: ++previewSnapshotVersion } };
    }
    const normalized = normalizeResponse(response);
    await new Promise((resolve) => window.setTimeout(resolve, 120));
    return normalized;
  }

  return normalizeResponse(await invoke<T>(name, args));
}

function withSettings(settings: SettingsConfig, applyAutoStart: boolean): AppSnapshot {
  return {
    ...mockSnapshot,
    auto_start_status: applyAutoStart
      ? (settings.auto_start_mcp ? "enabled" : "disabled")
      : mockSnapshot.auto_start_status,
    config: {
      ...mockSnapshot.config,
      settings
    }
  };
}

function withToolEnabled(name: string, enabled: boolean): AppSnapshot {
  // The write tools are one group, so the preview mirrors the backend rule.
  const tools = mockSnapshot.tools.map((tool) => (tool.name === name || (isWriteTool(name) && isWriteTool(tool.name)) ? { ...tool, enabled } : tool));
  return {
    ...mockSnapshot,
    tools,
    config: {
      ...mockSnapshot.config,
      tools: tools.map((tool) => ({ name: tool.name, enabled: tool.enabled }))
    }
  };
}

function withConnectionEnabled(id: string, enabled: boolean): AppSnapshot {
  return {
    ...mockSnapshot,
    config: {
      ...mockSnapshot.config,
      connections: mockSnapshot.config.connections.map((connection) =>
        connection.id === id ? { ...connection, enabled } : connection
      )
    }
  };
}

let mockEmergencyDisconnect = false;

function withEmergencyDisconnectToggled(): AppSnapshot {
  mockEmergencyDisconnect = !mockEmergencyDisconnect;
  return {
    ...mockSnapshot,
    emergency_disconnect: mockEmergencyDisconnect,
    config: {
      ...mockSnapshot.config,
      connections: mockSnapshot.config.connections.map((connection) => (
        mockEmergencyDisconnect ? { ...connection, enabled: false } : connection
      ))
    }
  };
}

function withAuditCleared(): AppSnapshot {
  return {
    ...mockSnapshot,
    audit_events: []
  };
}

/** Encrypted exports carry their own extension so a password-protected file is
 * distinguishable from a plaintext one on disk. Format detection on import still reads the
 * file header rather than trusting this. */
const ENCRYPTED_CONNECTION_EXTENSION = "dnxc";

/** Sentinel from WRONG_PASSWORD in src-tauri/src/transfer_crypto.rs, mapped to localized text
 * by the caller. A wrong password and a tampered file are indistinguishable. */
export const WRONG_PASSWORD_ERROR = "wrong_password";

function connectionTransferFileName(encrypted: boolean) {
  const date = new Date().toISOString().slice(0, 10);
  return encrypted
    ? `datanexa-connections-encrypted-${date}.${ENCRYPTED_CONNECTION_EXTENSION}`
    : `datanexa-connections-${date}.json`;
}

function mockWriteConnection(connectionId: string) {
  const connection = mockSnapshot.config.connections.find((entry) => entry.id === connectionId);
  if (!connection) throw new Error("connection_not_found: Demonstration connection does not exist.");
  return connection;
}

export const api = {
  bootStatus: () => command<BootStatus>("get_boot_status", undefined, mockBootStatus),
  finishOnboarding: async () => {
    if (isTauri) return invoke<void>("finish_onboarding");
    window.sessionStorage.setItem(previewOnboardingKey, "1");
    mockBootStatus.onboarding_pending = false;
    mockSnapshot.config = { ...mockSnapshot.config, onboarding_pending: false };
  },
  resetCorruptConfig: () =>
    command<ResetOutcome>("reset_corrupt_config", undefined, { backup_path: "Preview/config.toml.corrupt-preview.toml" }),
  openConfigDirectory: () => command<void>("open_config_directory", undefined, undefined),
  exitApp: () => command<void>("exit_app", undefined, undefined),
  restartApp: () => command<void>("restart_app"),
  snapshot: () => command<AppSnapshot>("get_app_snapshot", undefined, mockSnapshot),
  getWriteSchemas: (connectionId: string) => command<WriteSchema[]>("get_write_schemas", { connectionId }, isTauri ? undefined : mockWriteSchemas(mockWriteConnection(connectionId))),
  getWriteTables: (connectionId: string, schema: string, search?: string) => command<WriteTarget[]>("get_write_tables", { connectionId, schema, search: search ?? null }, isTauri ? undefined : mockWriteTables(mockWriteConnection(connectionId), schema, search)),
  saveWriteConfiguration: (connectionId: string, enabled: boolean, tables: WriteTable[], grants: WriteGrantInput[]) => command<AppSnapshot>("save_write_configuration", { connectionId, enabled, tables, grants }, mockSnapshot),
  openWriteApproval: () => command<void>("open_write_approval", undefined, undefined),
  previewWriteApproval: async (): Promise<void> => {
    if (isTauri) return command<void>("preview_write_approval");
    const url = new URL(window.location.href);
    url.search = "?write-approval-preview=1";
    window.open(url.toString(), "_blank", "noopener,noreferrer,width=760,height=640");
  },
  readyWriteApprovalPreview: () => isTauri ? command<void>("ready_write_approval_preview") : Promise.resolve(),
  closeWriteApprovalPreview: () => {
    if (isTauri) return command<void>("close_write_approval_preview");
    window.close();
    return Promise.resolve();
  },
  dragWriteApprovalPreview: () => isTauri ? command<void>("drag_write_approval_preview") : Promise.resolve(),
  getWriteApproval: () => command<WriteApprovalDto | null>("get_write_approval"),
  decideWriteApproval: (requestId: string, revision: number, approve: boolean) =>
    command<WriteStatus>("decide_write_approval", { requestId, revision, approve }),
  readyWriteApproval: () => command<void>("ready_write_approval"),
  readyPluginApproval: () => command<void>("ready_plugin_approval"),
  closeWriteApproval: () => command<void>("close_write_approval"),
  dragWriteApproval: () => command<void>("drag_write_approval"),
  jdbcStatus: () => command<JdbcStatus>("get_jdbc_status", undefined, mockJdbcStatus),
  installJdbcRuntime: () => command<JdbcStatus["runtime"]>("install_jdbc_runtime", undefined, mockJdbcStatus.runtime),
  removeJdbcRuntime: () => command<void>("remove_jdbc_runtime", undefined, undefined),
  checkJdbcRuntimeUpdate: () => command<string | null>("check_jdbc_runtime_update", undefined, null),
  checkJdbcRuntimeUpdateIfDue: () => command<string | null>("check_jdbc_runtime_update_if_due", undefined, null),
  checkAppUpdate: () => command<AppUpdateInfo | null>("check_app_update", undefined, null),
  checkUpdatesIfDue: () => command<string | null>("check_updates_if_due", undefined, null),
  installAppUpdate: (version: string) =>
    command<void>("install_app_update", { version }, undefined),
  jdbcStorageStatus: () => command<JdbcStorageStatus>("get_jdbc_storage_status", undefined, getMockJdbcStorageStatus()),
  clearJdbcCache: (selection: JdbcCacheSelection) => command<boolean>("clear_jdbc_cache", { selection }, true),
  stopJdbcDriverRuntime: (bundleId: string) => command<void>("stop_jdbc_driver_runtime", { bundleId }, undefined),
  openDataDirectory: () => command<void>("open_data_directory", undefined, undefined),
  installJdbcDriver: (input: InstallJdbcDriverInput) =>
    command<JdbcDriverBundle>("install_jdbc_driver", { input }, {
      schema_version: 1,
      bundle_id: crypto.randomUUID(),
      display_name: input.display_name,
      maven_coordinate: input.maven_coordinate,
      repository_url: "https://repo.maven.apache.org/maven2/",
      installed_at: new Date().toISOString(),
      driver_classes: [],
      files: [],
      total_size: 0,
      source: "maven"
    }),
  importJdbcDriver: (input: ImportJdbcDriverInput) =>
    command<JdbcDriverBundle>("import_jdbc_driver", { input }, {
      schema_version: 1,
      bundle_id: crypto.randomUUID(),
      display_name: input.display_name,
      maven_coordinate: "",
      repository_url: "",
      installed_at: new Date().toISOString(),
      driver_classes: [],
      files: [],
      total_size: 0,
      source: "local"
    }),
  deleteJdbcDriver: (bundleId: string) =>
    command<JdbcStatus>("delete_jdbc_driver", { bundleId }, mockJdbcStatus),
  createAccessToken: (name: string) => command<AccessTokenSecretResult>("create_access_token", { name }, { token_id: "preview-new-token", secret: "preview-new-secret" }),
  renameAccessToken: (id: string, name: string) => command<AppSnapshot>("rename_access_token", { id, name }, mockSnapshot),
  setAccessTokenEnabled: (id: string, enabled: boolean) => command<AppSnapshot>("set_access_token_enabled", { id, enabled }, mockSnapshot),
  rotateAccessToken: (id: string) => command<AccessTokenSecretResult>("rotate_access_token", { id }, { token_id: id, secret: "preview-rotated-secret" }),
  listPluginGrants: () => command<PluginGrant[]>("list_plugin_grants", undefined, mockPluginGrants),
  updatePluginGrant: (id: string, update: PluginGrantUpdate) => command<null>("update_plugin_grant", { id, update }, import.meta.env.DEV ? null : undefined),
  deleteAccessToken: (id: string) => command<AppSnapshot>("delete_access_token", { id }, mockSnapshot),
  getAccessTokenSecret: (id: string) => command<AccessTokenSecretResult>("get_access_token_secret", { id }, { token_id: id, secret: "preview-token-secret" }),
  setTokenConnectionAllowed: (tokenId: string, connectionId: string, allowed: boolean) => command<AppSnapshot>("set_token_connection_allowed", { tokenId, connectionId, allowed }, mockSnapshot),
  setTokenWriteAllowed: (tokenId: string, connectionId: string, operation: WriteOperation, allowed: boolean) =>
    command<AppSnapshot>("set_token_write_allowed", { tokenId, connectionId, operation, allowed }, mockSnapshot),
  setTokenToolAllowed: (tokenId: string, toolName: string, allowed: boolean) => command<AppSnapshot>("set_token_tool_allowed", { tokenId, toolName, allowed }, mockSnapshot),
  saveServerConfig: (server: ServerConfig) =>
    command<AppSnapshot>("save_server_config", { server }, mockSnapshot),
  saveSettingsConfig: (settings: SettingsConfig, applyAutoStart = false) => {
    // Keep the mock snapshot in sync so the 15-second background refresh does
    // not revert a saved choice while previewing.
    if (applyAutoStart) {
      mockSnapshot.auto_start_status = settings.auto_start_mcp ? "enabled" : "disabled";
    }
    mockSnapshot.config.settings = settings;
    return command<AppSnapshot>("save_settings_config", { settings, applyAutoStart }, withSettings(settings, applyAutoStart));
  },
  logFrontendEvent: (kind: string, message: string) => {
    // Silently dropped in browser preview mode; there is nothing to persist.
    if (!isTauri) return Promise.resolve();
    return invoke<void>("log_frontend_event", { kind, message });
  },
  openDebugLogDirectory: () => command<void>("open_debug_log_directory", undefined, undefined),
  takePendingNavigation: () =>
    isTauri
      ? invoke<MainNavigationPayload | null>("take_pending_navigation")
      : Promise.resolve<MainNavigationPayload | null>(null),
  pickSqliteFile: async (title: string): Promise<string | null> => {
    const extensions = ["db", "sqlite", "sqlite3", "db3"];
    if (isTauri) {
      return open({ title, multiple: false, directory: false, filters: [{ name: "SQLite", extensions }] });
    }
    // Browsers do not expose local paths; the preview only needs the file name.
    return new Promise((resolve) => {
      const input = document.createElement("input");
      input.type = "file";
      input.accept = extensions.map((extension) => `.${extension}`).join(",");
      input.addEventListener("change", () => resolve(input.files?.[0]?.name ?? null), { once: true });
      input.addEventListener("cancel", () => resolve(null), { once: true });
      input.click();
    });
  },
  /** Picks the destination only, so the caller can defer any busy state until
   * after the native dialog closes. */
  pickConnectionExportPath: async (locale: Locale, encrypted: boolean) => {
    if (!isTauri) {
      throw new Error(formatMessage(previewText.desktopOnly, { name: "export_connections" }));
    }
    const dialogText = messages[locale].fileDialog;
    const path = await save({
      title: dialogText.exportConnectionsTitle,
      defaultPath: connectionTransferFileName(encrypted),
      filters: encrypted
        ? [{ name: dialogText.encryptedConnectionFile, extensions: [ENCRYPTED_CONNECTION_EXTENSION] }]
        : [{ name: dialogText.connectionFile, extensions: ["json"] }]
    });
    if (!path) return null;
    return path as string;
  },
  exportConnections: (path: string, password: string | null) =>
    command<number>("export_connections", { path, password }),
  /** Picks the file only. Deciding whether a password is needed belongs to
   * `inspectConnectionFile`, so the caller can prompt before anything is imported. */
  pickConnectionImportFile: async (locale: Locale) => {
    if (!isTauri) {
      throw new Error(formatMessage(previewText.desktopOnly, { name: "import_connections" }));
    }
    const dialogText = messages[locale].fileDialog;
    const path = await open({
      title: dialogText.importConnectionsTitle,
      multiple: false,
      directory: false,
      filters: [
        { name: dialogText.connectionFile, extensions: ["json", ENCRYPTED_CONNECTION_EXTENSION] }
      ]
    });
    if (!path) return null;
    return path as string;
  },
  inspectConnectionFile: (path: string) =>
    command<ConnectionFileInspection>("inspect_connection_file", { path }),
  importConnections: (path: string, password: string | null) =>
    command<ImportConnectionsResult>("import_connections", { path, password }),
  setMcpToolEnabled: (name: string, enabled: boolean) =>
    command<AppSnapshot>("set_mcp_tool_enabled", { name, enabled }, withToolEnabled(name, enabled)),
  previewConnectionWriteImpact: (input: ConnectionInput) =>
    command<boolean>("preview_connection_write_impact", { input }, false),
  upsertConnection: (input: ConnectionInput) =>
    command<AppSnapshot>("upsert_connection", { input }, mockSnapshot),
  deleteConnection: (id: string) => command<AppSnapshot>("delete_connection", { id }, mockSnapshot),
  setConnectionEnabled: (id: string, enabled: boolean) =>
    command<AppSnapshot>("set_connection_enabled", { id, enabled }, withConnectionEnabled(id, enabled)),
  disableAllConnections: () =>
    command<AppSnapshot>("disable_all_connections", undefined, withEmergencyDisconnectToggled()),
  clearAuditEvents: () =>
    command<AppSnapshot>("clear_audit_events", undefined, withAuditCleared()),
  retryAuditMigration: () => command<AppSnapshot>("retry_audit_migration", undefined, mockSnapshot),
  clearLegacyAuditLog: () => command<AppSnapshot>("clear_legacy_audit_log", undefined, mockSnapshot),
  testConnection: (id: string) => command<string>("test_connection", { id }, previewText.previewTestConnection),
  testConnectionInput: (input: ConnectionInput) =>
    command<string>("test_connection_input", { input }, previewText.previewTestConnection),
  diagnoseConnection: (id: string) =>
    command<ConnectionDiagnostics>("diagnose_connection", { id }, {
      id,
      name: "Preview connection",
      database_type: "postgres",
      host: "localhost",
      port: 5432,
      database: "app",
      username: "readonly_user",
      ssl_mode: "prefer",
      credential_ref_present: true,
      credential_state: "saved",
      query_timeout_ms: 8000,
      max_connections: 1,
      hint: previewText.previewDiagnostics
    }),
  startServer: () => {
    mockSnapshot.server_status = {
      ...mockSnapshot.server_status,
      running: true,
      started_at: new Date().toISOString()
    };
    return command<AppSnapshot>("start_mcp_server", undefined, mockSnapshot);
  },
  stopServer: () => {
    mockEmergencyDisconnect = false;
    mockSnapshot.server_status = { ...mockSnapshot.server_status, running: false, started_at: null };
    return command<AppSnapshot>("stop_mcp_server", undefined, mockSnapshot);
  },
  policyCheck: (kind: DatabaseType, sql: string, maxRows = 500) =>
    command<PolicyCheckResult>(
      "policy_check",
      { kind, sql, maxRows },
      {
        allowed: /^\s*(select|with|explain)\b/i.test(sql) && !/;\s*\S|drop|truncate|delete|update|insert|alter|create/i.test(sql),
        reason: previewText.previewPolicyReason,
        rewritten_sql: /^\s*(select|with)\b/i.test(sql) ? `${sql.replace(/;+\s*$/, "")} LIMIT ${maxRows}` : null
      }
    ),
  minimizeWindow: () => command<void>("minimize_main_window", undefined, undefined),
  hideWindow: () => command<void>("hide_main_window", undefined, undefined),
  startWindowDrag: () => command<void>("start_window_drag", undefined, undefined),
  setWindowMaterialTheme: (dark: boolean | null) =>
    command<[boolean, boolean]>("set_window_material_theme", { dark }, [dark ?? systemTheme() === "dark", false]),
  openProjectHomepage: () => {
    if (!isTauri) {
      window.open("https://github.com/MingoZacwu/DataNexa", "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_project_homepage", undefined, undefined);
  },
  openProjectIssues: () => {
    if (!isTauri) {
      window.open("https://github.com/MingoZacwu/DataNexa/issues/new/choose", "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_project_issues", undefined, undefined);
  },
  openProjectReleases: () => {
    if (!isTauri) {
      window.open("https://github.com/MingoZacwu/DataNexa/releases", "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_project_releases", undefined, undefined);
  },
  openGithubAccelerationProvider: () => {
    if (!isTauri) {
      window.open("https://gh-proxy.com", "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_github_acceleration_provider", undefined, undefined);
  },
  openProjectSite: () => {
    if (!isTauri) {
      window.open("https://mingozacwu.github.io/datanexa-site/", "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_project_site", undefined, undefined);
  },
  // The help page lives on the project site; `anchor` deep-links to a chapter
  // (`#jdbc`, `#faq`, …) so contextual entries can point at the relevant part.
  openProjectHelp: (anchor?: string | null) => {
    const section = (anchor ?? "").trim().replace(/^#/, "");
    if (!isTauri) {
      const hash = section ? `#${section}` : "";
      window.open(`https://mingozacwu.github.io/datanexa-site/help.html${hash}`, "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_project_help", { anchor: section || null }, undefined);
  },
  // Passing no version opens the changelog top; passing one deep-links to that
  // version's card (`#v<version>`), matching the anchors the site generates.
  openProjectChangelog: (version?: string | null) => {
    if (!isTauri) {
      const tag = (version ?? "").trim().replace(/^v/i, "");
      const hash = tag ? `#v${tag}` : "";
      window.open(`https://mingozacwu.github.io/datanexa-site/changelog.html${hash}`, "_blank", "noopener,noreferrer");
      return Promise.resolve();
    }
    return command<void>("open_project_changelog", { version: version ?? null }, undefined);
  }
};
