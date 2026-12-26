import * as Dialog from "@radix-ui/react-dialog";
import clsx from "clsx";
import { Cable, Database, FolderOpen, MoreVertical, PenLine, Power, RotateCcw, SearchCheck, Trash2, X } from "lucide-react";
import { useState } from "react";
import type { FormEvent } from "react";
import { formatMessage, type I18nMessages, type Locale } from "../../i18n";
import { writeMessages } from "../../write-i18n";
import type { ConnectionConfig, DatabaseType, JdbcDriverBundle } from "../../types";
import { DATABASE_LOGOS } from "../../app/assets";
import { defaultPort, updateScrollFade, useScrollFade } from "../../app/utils";
import { ListEmptyArt } from "../../components/EmptyStateArt";
import { Field, FormSection, IconTooltip, StatusPill } from "../../components/ui";
import { api } from "../../lib/tauri";
import { suggestJdbcUrl } from "./jdbc-templates";

const DATABASE_TYPE_OPTIONS: DatabaseType[] = ["sqlite", "mysql", "postgres", "jdbc"];

const DATABASE_TYPE_LABELS: Record<DatabaseType, string> = {
  sqlite: "SQLite",
  mysql: "MySQL",
  postgres: "PostgreSQL",
  jdbc: "JDBC"
};

export function ConnectionsView({
  t,
  locale,
  onOpenWriteCenter,
  connections,
  busy,
  onEdit,
  onDelete,
  onTest,
  onDiagnose,
  onToggleEnabled,
  migrationReady,
  onCopyName
}: {
  t: I18nMessages;
  locale: Locale;
  onOpenWriteCenter: (connectionId: string) => void;
  connections: ConnectionConfig[];
  busy: boolean;
  onEdit: (connection: ConnectionConfig) => void;
  onDelete: (id: string) => void;
  onTest: (id: string) => void;
  onDiagnose: (id: string) => void;
  onToggleEnabled: (id: string, enabled: boolean) => void;
  migrationReady: boolean;
  onCopyName: (name: string) => void;
}) {
  const [selectedId, setSelectedId] = useState(connections[0]?.id ?? "");
  const wt = writeMessages[locale];
  const selected = connections.find((connection) => connection.id === selectedId) ?? connections[0];

  return (
    <section className="connections-workbench">
      <div className="panel connection-browser">
        <div className="data-list-header">
          <span>{t.connections.title}</span>
          <span>{connections.length}</span>
        </div>
        <div className="connection-list page-scroll-list">
        {connections.length === 0 ? (
          <ListEmptyArt label={t.connections.empty} />
        ) : (
          connections.map((connection) => (
            <ConnectionRow
              t={t}
              key={connection.id}
              connection={connection}
              busy={busy}
              onEdit={onEdit}
              onDelete={onDelete}
              onTest={onTest}
              onDiagnose={onDiagnose}
              onToggleEnabled={onToggleEnabled}
              migrationReady={migrationReady}
              selected={selected?.id === connection.id}
              onSelect={() => setSelectedId(connection.id)}
            />
          ))
        )}
        </div>
      </div>
      <aside className="panel connection-inspector">
        {selected ? (
          <>
            <div className="inspector-heading">
              <ConnectionListItem t={t} connection={selected} showJdbcBadge={false} onCopyName={onCopyName} />
              <button type="button" className="button ghost" disabled={busy} onClick={() => onEdit(selected)}>{t.connections.edit}</button>
            </div>
            <dl className="inspector-grid">
              {selected.type === "jdbc" ? (
                <div className="inspector-grid-wide"><dt>{t.connectionDialog.jdbcUrl}</dt><dd><code title={selected.jdbc_url ?? undefined}>{selected.jdbc_url || "-"}</code></dd></div>
              ) : (
                <>
                  <div><dt>{t.connectionDialog.host}</dt><dd><code>{selected.type === "sqlite" ? "LOCAL" : selected.host || "-"}</code></dd></div>
                  <div><dt>{t.connectionDialog.port}</dt><dd><code>{selected.type === "sqlite" ? "-" : selected.port ?? defaultPort(selected.type)}</code></dd></div>
                  <div><dt>{t.connectionDialog.database}</dt><dd><code>{selected.database || "-"}</code></dd></div>
                </>
              )}
              <div><dt>{t.connectionDialog.username}</dt><dd><code>{selected.username || "-"}</code></dd></div>
              <div><dt>{t.connectionDialog.sslMode}</dt><dd>{selected.ssl_mode || "-"}</dd></div>
              <div><dt>{t.connectionDialog.maxRows}</dt><dd>{selected.max_rows}</dd></div>
              <div><dt>{t.connectionDialog.queryTimeoutMs}</dt><dd>{selected.query_timeout_ms} ms</dd></div>
              <div><dt>{t.connectionDialog.maxConnections}</dt><dd>{selected.max_connections}</dd></div>
              <div className={selected.type === "jdbc" ? undefined : "inspector-grid-wide"}><dt>{t.connectionDialog.maxResultBytes}</dt><dd>{Math.round(selected.max_result_bytes / 1024)} KiB</dd></div>
            </dl>
            <div className="inspector-actions">
              <button type="button" className="button soft" disabled={busy || !selected.enabled || !migrationReady} onClick={() => onTest(selected.id)}><Cable size={15} />{t.connections.test}</button>
              <button type="button" className="button ghost" disabled={busy || !selected.enabled || selected.type === "jdbc"} onClick={() => onDiagnose(selected.id)}><SearchCheck size={15} />{t.connections.diagnose}</button>
              <button type="button" className="button ghost inspector-action-wide" onClick={() => onOpenWriteCenter(selected.id)}><PenLine size={15} />{wt.openCenter}</button>
            </div>
          </>
        ) : <div className="empty-state">{t.connections.empty}</div>}
      </aside>
    </section>
  );
}

export function ConnectionDialog({
  t,
  editing,
  busy,
  password,
  clearPassword,
  onPasswordChange,
  onClearPasswordChange,
  onEditingChange,
  onTest,
  migrationReady,
  jdbcDrivers,
  onSubmit,
  onClose
}: {
  t: I18nMessages;
  editing: ConnectionConfig | null;
  busy: boolean;
  password: string;
  clearPassword: boolean;
  onPasswordChange: (value: string) => void;
  onClearPasswordChange: (checked: boolean) => void;
  onEditingChange: (connection: ConnectionConfig) => void;
  onTest: () => void;
  migrationReady: boolean;
  jdbcDrivers: JdbcDriverBundle[];
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
  onClose: () => void;
}) {
  const scrollFadeRef = useScrollFade();

  if (!editing) return null;

  return (
    <Dialog.Root open onOpenChange={(open) => !open && onClose()}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-overlay" />
        <Dialog.Content className="connection-dialog">
          <div className="dialog-titlebar">
            <div>
              <Dialog.Title>{editing.id.startsWith("connection_") ? t.connectionDialog.addTitle : t.connectionDialog.editTitle}</Dialog.Title>
              <Dialog.Description>{t.connectionDialog.description}</Dialog.Description>
            </div>
            <Dialog.Close asChild>
              <button type="button" className="icon-button" aria-label={t.common.close}>
                <X size={18} />
              </button>
            </Dialog.Close>
          </div>

          <form className="connection-form" onSubmit={onSubmit}>
            <div className="connection-form-scroll" ref={scrollFadeRef} onScroll={updateScrollFade}>
            <FormSection title={t.connectionDialog.basicInfo}>
              <Field label={t.connectionDialog.name} span>
                <input value={editing.name} onChange={(event) => onEditingChange({ ...editing, name: event.target.value })} required />
              </Field>
              <div className="field span-all">
                <span>{t.connectionDialog.databaseType}</span>
                <div className="db-type-grid" role="radiogroup" aria-label={t.connectionDialog.databaseType}>
                  {DATABASE_TYPE_OPTIONS.map((type) => (
                    <button
                      key={type}
                      type="button"
                      role="radio"
                      aria-checked={editing.type === type}
                      className={clsx("db-type-option", editing.type === type && "selected")}
                      onClick={() => {
                        if (type === editing.type) return;
                        const bundleId = type === "jdbc"
                          ? editing.jdbc_bundle_id ?? jdbcDrivers[0]?.bundle_id ?? null
                          : null;
                        onEditingChange({
                          ...editing,
                          type,
                          database: type === "jdbc" ? "" : editing.database,
                          host: type === "jdbc" ? null : editing.host,
                          port: defaultPort(type),
                          ssl_mode: type === "sqlite" || type === "jdbc" ? null : editing.ssl_mode ?? "prefer",
                          jdbc_bundle_id: bundleId,
                          jdbc_url: type === "jdbc"
                            ? suggestJdbcUrl(editing.jdbc_url, jdbcDrivers.find((driver) => driver.bundle_id === bundleId))
                            : null,
                          jdbc_driver_class: type === "jdbc" ? editing.jdbc_driver_class ?? null : null
                        });
                      }}
                    >
                      <span className="db-type-logo">
                        {DATABASE_LOGOS[type]
                          ? <img src={DATABASE_LOGOS[type]} alt="" aria-hidden="true" />
                          : <Database size={16} aria-hidden="true" />}
                      </span>
                      <span className="db-type-name">{DATABASE_TYPE_LABELS[type]}</span>
                    </button>
                  ))}
                </div>
              </div>
            </FormSection>

            <FormSection title={t.connectionDialog.connectionInfo}>
              {editing.type === "sqlite" ? (
                <>
                  <SqliteFileField t={t} path={editing.database} disabled={busy} onChange={(database) => onEditingChange({ ...editing, database })} />
                  {editing.credential_ref && (
                    <div className="field span-all">
                      <span>{t.connectionDialog.password}</span>
                      <div className="readonly-row">
                        <span className={clsx("readonly-value", clearPassword && "pending")}>
                          {clearPassword ? t.connectionDialog.clearPasswordPending : t.connectionDialog.passwordStored}
                        </span>
                        <button
                          type="button"
                          className="text-button"
                          disabled={busy}
                          onClick={() => onClearPasswordChange(!clearPassword)}
                        >
                          {clearPassword ? t.connectionDialog.cancelClearCredential : t.connectionDialog.clearCredentialShort}
                        </button>
                      </div>
                    </div>
                  )}
                </>
              ) : editing.type === "jdbc" ? (
                <>
                  <Field label={t.connectionDialog.jdbcDriver} span>
                    <select
                      value={editing.jdbc_bundle_id ?? ""}
                      onChange={(event) => {
                        const bundleId = event.target.value || null;
                        const bundle = jdbcDrivers.find((driver) => driver.bundle_id === bundleId);
                        const keepsClass = Boolean(
                          editing.jdbc_driver_class
                            && bundle?.driver_classes.includes(editing.jdbc_driver_class)
                        );
                        onEditingChange({
                          ...editing,
                          jdbc_bundle_id: bundleId,
                          jdbc_url: suggestJdbcUrl(editing.jdbc_url, bundle),
                          jdbc_driver_class: keepsClass ? editing.jdbc_driver_class : null
                        });
                      }}
                      required
                    >
                      <option value="" disabled>{t.connectionDialog.jdbcDriverPlaceholder}</option>
                      {jdbcDrivers.map((driver) => (
                        <option key={driver.bundle_id} value={driver.bundle_id}>{driver.display_name} · {driver.source === "local" ? t.settings.localDriver : driver.maven_coordinate}</option>
                      ))}
                    </select>
                  </Field>
                  <DriverClassField
                    t={t}
                    bundle={jdbcDrivers.find((driver) => driver.bundle_id === editing.jdbc_bundle_id)}
                    value={editing.jdbc_driver_class ?? null}
                    onChange={(value) => onEditingChange({ ...editing, jdbc_driver_class: value })}
                  />
                  <Field label={t.connectionDialog.jdbcUrl} span>
                    <input
                      value={editing.jdbc_url ?? ""}
                      onChange={(event) => onEditingChange({ ...editing, jdbc_url: event.target.value })}
                      placeholder="jdbc:vendor:..."
                      autoComplete="off"
                      required
                    />
                  </Field>
                  <Field label={t.connectionDialog.username}>
                    <input value={editing.username ?? ""} onChange={(event) => onEditingChange({ ...editing, username: event.target.value })} />
                  </Field>
                  <PasswordField
                    t={t}
                    value={password}
                    saved={Boolean(editing.credential_ref)}
                    clearPassword={clearPassword}
                    busy={busy}
                    onChange={onPasswordChange}
                    onClearChange={onClearPasswordChange}
                  />
                </>
              ) : (
                <>
                  <Field label={t.connectionDialog.host}>
                    <input value={editing.host ?? ""} onChange={(event) => onEditingChange({ ...editing, host: event.target.value })} required />
                  </Field>
                  <Field label={t.connectionDialog.port}>
                    <input type="number" value={editing.port ?? defaultPort(editing.type) ?? ""} onChange={(event) => onEditingChange({ ...editing, port: Number(event.target.value) })} required />
                  </Field>
                  <Field label={t.connectionDialog.database}>
                    <input value={editing.database} onChange={(event) => onEditingChange({ ...editing, database: event.target.value })} required />
                  </Field>
                  <Field label={t.connectionDialog.sslMode}>
                    <select value={editing.ssl_mode ?? "prefer"} onChange={(event) => onEditingChange({ ...editing, ssl_mode: event.target.value })}>
                      <option value="disable">{t.connectionDialog.sslDisable}</option>
                      <option value="prefer">{t.connectionDialog.sslPrefer}</option>
                      <option value="require">{t.connectionDialog.sslRequire}</option>
                    </select>
                  </Field>
                  <Field label={t.connectionDialog.username}>
                    <input value={editing.username ?? ""} onChange={(event) => onEditingChange({ ...editing, username: event.target.value })} />
                  </Field>
                  <PasswordField
                    t={t}
                    value={password}
                    saved={Boolean(editing.credential_ref)}
                    clearPassword={clearPassword}
                    busy={busy}
                    onChange={onPasswordChange}
                    onClearChange={onClearPasswordChange}
                  />
                </>
              )}
            </FormSection>

            <FormSection title={t.connectionDialog.limits}>
              <Field label={t.connectionDialog.maxRows}>
                <input type="number" min={1} max={5000} value={editing.max_rows} onChange={(event) => onEditingChange({ ...editing, max_rows: Number(event.target.value) })} />
              </Field>
              <Field label={t.connectionDialog.queryTimeoutMs}>
                <input type="number" min={500} value={editing.query_timeout_ms} onChange={(event) => onEditingChange({ ...editing, query_timeout_ms: Number(event.target.value) })} />
              </Field>
              <Field label={t.connectionDialog.maxConnections}>
                <input type="number" min={1} max={3} value={editing.max_connections} onChange={(event) => onEditingChange({ ...editing, max_connections: Number(event.target.value) })} />
              </Field>
              <Field label={t.connectionDialog.maxResultBytes}>
                <input type="number" min={64} max={8192} step={64} value={Math.round(editing.max_result_bytes / 1024)} onChange={(event) => onEditingChange({ ...editing, max_result_bytes: Number(event.target.value) * 1024 })} />
              </Field>
            </FormSection>
            </div>

            <footer>
              <button type="button" className="button soft" disabled={busy || !migrationReady || (editing.type === "jdbc" && !editing.jdbc_bundle_id)} onClick={onTest}>
                <Cable size={16} />
                {t.connections.test}
              </button>
              <Dialog.Close asChild>
                <button type="button" className="button ghost">{t.common.cancel}</button>
              </Dialog.Close>
              <button type="submit" className="button primary" disabled={busy || (editing.type === "jdbc" && !editing.jdbc_bundle_id)}>{t.connectionDialog.save}</button>
            </footer>
          </form>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function PasswordField({
  t,
  value,
  saved,
  clearPassword,
  busy,
  onChange,
  onClearChange
}: {
  t: I18nMessages;
  value: string;
  saved: boolean;
  clearPassword: boolean;
  busy: boolean;
  onChange: (value: string) => void;
  onClearChange: (pending: boolean) => void;
}) {
  const placeholder = clearPassword
    ? t.connectionDialog.clearPasswordPending
    : saved ? t.connectionDialog.keepExistingPassword : t.connectionDialog.enterPassword;
  const actionLabel = clearPassword ? t.connectionDialog.cancelClearCredential : t.connectionDialog.clearSavedCredential;

  return (
    <div className="field">
      <span>{t.connectionDialog.password}</span>
      <div className={clsx("credential-input-wrap", clearPassword && "pending")}>
        <input
          type="password"
          value={value}
          onChange={(event) => onChange(event.target.value)}
          disabled={clearPassword}
          placeholder={placeholder}
          autoComplete="new-password"
        />
        {saved && (
          <IconTooltip label={actionLabel}>
            <button
              type="button"
              className="field-inline-icon credential-clear-icon"
              aria-label={actionLabel}
              disabled={busy}
              onClick={() => onClearChange(!clearPassword)}
            >
              {clearPassword ? <RotateCcw size={14} /> : <Trash2 size={14} />}
            </button>
          </IconTooltip>
        )}
      </div>
    </div>
  );
}

function SqliteFileField({ t, path, disabled, onChange }: {
  t: I18nMessages;
  path: string;
  disabled: boolean;
  onChange: (path: string) => void;
}) {
  const [picking, setPicking] = useState(false);
  const [pickFailed, setPickFailed] = useState(false);

  async function browse() {
    setPicking(true);
    setPickFailed(false);
    try {
      const selected = await api.pickSqliteFile(t.fileDialog.pickSqliteFile);
      if (selected) onChange(selected);
    } catch {
      setPickFailed(true);
    } finally {
      setPicking(false);
    }
  }

  return (
    <div className="sqlite-file-field span-all">
      <Field label={t.connectionDialog.databaseFile}>
        <input value={path} onChange={(event) => { setPickFailed(false); onChange(event.target.value); }}
          placeholder="E:/data/app.db" disabled={disabled || picking} required />
      </Field>
      <button type="button" className="button soft" onClick={() => void browse()} disabled={disabled || picking} aria-label={t.fileDialog.pickSqliteFile}>
        <FolderOpen size={16} />{t.fileDialog.browse}
      </button>
      {pickFailed && <p className="field-note span-all" role="alert">{t.fileDialog.sqliteFilePickerFailed}</p>}
    </div>
  );
}

function DriverClassField({
  t,
  bundle,
  value,
  onChange
}: {
  t: I18nMessages;
  bundle: JdbcDriverBundle | undefined;
  value: string | null;
  onChange: (value: string | null) => void;
}) {
  const classes = bundle?.driver_classes ?? [];
  const [manual, setManual] = useState(Boolean(value));

  if (classes.length === 0) {
    return (
      <div className="field span-all">
        <span>{t.connectionDialog.jdbcDriverClass}</span>
        <input value={value ?? ""} onChange={(event) => onChange(event.target.value || null)} placeholder={t.connectionDialog.jdbcDriverClassPlaceholder} />
        <p className="field-note">{t.connectionDialog.driverClassNotReported}</p>
      </div>
    );
  }

  if (classes.length > 1) {
    return (
      <div className="field span-all">
        <span>{t.connectionDialog.jdbcDriverClass}</span>
        <select value={value ?? ""} onChange={(event) => onChange(event.target.value || null)}>
          <option value="">{t.connectionDialog.driverClassAutoOption}</option>
          {classes.map((name) => (
            <option key={name} value={name}>{name}</option>
          ))}
        </select>
      </div>
    );
  }

  const detected = classes[0];

  if (!manual) {
    return (
      <div className="field span-all">
        <span>{t.connectionDialog.jdbcDriverClass}</span>
        <div className="readonly-row">
          <code className="driver-class-name" title={detected}>{detected}</code>
          <StatusPill tone="green" label={t.connectionDialog.driverClassAutoDetected} />
          <button type="button" className="text-button" onClick={() => setManual(true)}>
            {t.connectionDialog.driverClassManual}
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="field span-all">
      <span>{t.connectionDialog.jdbcDriverClass}</span>
      <div className="field-inline-wrap">
        <input value={value ?? ""} onChange={(event) => onChange(event.target.value || null)} placeholder={detected} />
        <IconTooltip label={t.connectionDialog.driverClassRestoreAuto}>
          <button
            type="button"
            className="field-inline-icon restore-icon"
            aria-label={t.connectionDialog.driverClassRestoreAuto}
            onClick={() => {
              onChange(null);
              setManual(false);
            }}
          >
            <RotateCcw size={14} />
          </button>
        </IconTooltip>
      </div>
    </div>
  );
}

function ConnectionRow({
  t,
  connection,
  busy,
  onEdit,
  onDelete,
  onTest,
  onDiagnose,
  onToggleEnabled,
  migrationReady,
  selected,
  onSelect
}: {
  t: I18nMessages;
  connection: ConnectionConfig;
  busy: boolean;
  onEdit: (connection: ConnectionConfig) => void;
  onDelete: (id: string) => void;
  onTest: (id: string) => void;
  onDiagnose: (id: string) => void;
  onToggleEnabled: (id: string, enabled: boolean) => void;
  migrationReady: boolean;
  selected?: boolean;
  onSelect?: () => void;
}) {
  return (
    <div className={clsx("connection-row", !connection.enabled && "disabled", selected && "selected")}>
      <button type="button" className="connection-select" onClick={onSelect}>
        <ConnectionListItem t={t} connection={connection} />
      </button>
      <div className="row-actions">
        <IconTooltip label={formatMessage(t.connections.toggleEnabled, { name: connection.name })}>
          <button
            type="button"
            className={clsx("icon-button connection-toggle-button", !connection.enabled && "off")}
            onClick={() => onToggleEnabled(connection.id, !connection.enabled)}
            disabled={busy}
            aria-label={formatMessage(t.connections.toggleEnabled, { name: connection.name })}
          >
            <Power size={17} />
          </button>
        </IconTooltip>
        <IconTooltip label={t.connections.test}>
          <button type="button" className="icon-button" onClick={() => onTest(connection.id)} disabled={busy || !connection.enabled || !migrationReady}>
            <Cable size={17} />
          </button>
        </IconTooltip>
        <IconTooltip label={t.connections.diagnose}>
          <button type="button" className="icon-button" onClick={() => onDiagnose(connection.id)} disabled={busy || !connection.enabled || connection.type === "jdbc"}>
            <SearchCheck size={17} />
          </button>
        </IconTooltip>
        <IconTooltip label={t.connections.edit}>
          <button type="button" className="icon-button" onClick={() => onEdit(connection)} disabled={busy}>
            <MoreVertical size={17} />
          </button>
        </IconTooltip>
        <IconTooltip label={t.connections.delete}>
          <button type="button" className="icon-button danger" onClick={() => onDelete(connection.id)} disabled={busy}>
            <Trash2 size={17} />
          </button>
        </IconTooltip>
      </div>
    </div>
  );
}

export function ConnectionListItem({ t, connection, compact = false, showJdbcBadge = true, onCopyName }: { t: I18nMessages; connection: ConnectionConfig; compact?: boolean; showJdbcBadge?: boolean; onCopyName?: (name: string) => void }) {
  const copyLabel = t.connections.copyName;
  return (
    <div className={clsx("connection-item", compact && "compact")}>
      <div className={clsx("db-badge", connection.type, !connection.enabled && "disabled")}>
        {DATABASE_LOGOS[connection.type]
          ? <img src={DATABASE_LOGOS[connection.type]} alt="" aria-hidden="true" />
          : <Database size={24} aria-hidden="true" />}
      </div>
      <div className="connection-info">
        <div>
          {onCopyName ? (
            <IconTooltip label={copyLabel}>
              <button type="button" className="connection-name-copy" aria-label={copyLabel} onClick={() => onCopyName(connection.name)}>
                {connection.name}
              </button>
            </IconTooltip>
          ) : <strong>{connection.name}</strong>}
          {showJdbcBadge && connection.type === "jdbc" && <StatusPill tone="blue" label="JDBC" />}
          <StatusPill tone={connection.enabled ? "green" : "slate"} label={connection.enabled ? t.connections.enabled : t.connections.paused} />
        </div>
        <p title={connection.type === "jdbc" ? connection.jdbc_url ?? undefined : undefined}>
          {connection.type === "sqlite"
            ? connection.database || t.connections.noDatabaseFile
            : connection.type === "jdbc"
              ? connection.jdbc_url || "-"
              : `${connection.host || "-"}:${connection.port ?? defaultPort(connection.type)}`}
        </p>
      </div>
    </div>
  );
}
