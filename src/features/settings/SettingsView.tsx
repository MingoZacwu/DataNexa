import * as Dialog from "@radix-ui/react-dialog";
import * as Switch from "@radix-ui/react-switch";
import { open } from "@tauri-apps/plugin-dialog";
import clsx from "clsx";
import {
  AlertTriangle,
  AppWindow,
  Bug,
  Check,
  CheckCircle2,
  CircleDashed,
  Coffee,
  Database,
  Download,
  ExternalLink,
  FileDown,
  FileText,
  FileUp,
  FolderOpen,
  Gauge,
  HardDrive,
  Activity,
  Github,
  Home,
  Info,
  KeyRound,
  Monitor,
  Network,
  PackagePlus,
  Plus,
  RefreshCw,
  RotateCcw,
  ScrollText,
  SearchCheck, ShieldAlert,
  ShieldCheck,
  ShieldOff,
  SlidersHorizontal,
  Sparkle,
  Square,
  SquareArrowUpRight,
  Trash2,
  X
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import appConfig from "../../../app.config.json";
import brandLogoUrl from "../../../resources/datanexa.png";
import { formatMessage, languageOptions, normalizeLocale, type I18nMessages, type Locale } from "../../i18n";
import type { AppSnapshot, AuditEvent, DatabaseType, ImportJdbcDriverInput, InstallJdbcDriverInput, JdbcCacheSelection, JdbcDriverCapabilities, JdbcDriverRuntimeInfo, JdbcInstallProgress, JdbcRuntimeInstallProgress, JdbcStatus, JdbcStorageStatus, PolicyCheckResult, ProcessUsageInfo, ServerConfig, SettingsConfig } from "../../types";
import type { UpdateState } from "../../lib/updater";
import type { EffectiveTheme, SettingsTab, ThemeMode } from "../../app/types";
import { updateScrollFade, useScrollFade } from "../../app/utils";
import { Field, IconTooltip, StatusPill, SwitchField } from "../../components/ui";
import { ThemeModeControl } from "../../components/chrome";
import { CapsuleDock } from "../../components/capsule-dock/CapsuleDock";
import { EncryptionPasswordDialog } from "./EncryptionPasswordDialog";

const APP_VERSION = appConfig.version;
// Must match the backend snapshot list limit (audit.rs MAX_AUDIT_LIST_EVENTS).
const AUDIT_LIST_LIMIT = 5000;
const AUDIT_RETENTION_DAY_OPTIONS = [3, 7, 15, 30];
// Number of clicks on the about-page version badge that reveal the hidden
// debug options panel, mirroring the classic developer-mode gesture.
const DEBUG_OPTIONS_UNLOCK_TAPS = 5;

function SettingsLayout({ t, tab, onTabChange, children }: {
  t: I18nMessages;
  tab: SettingsTab;
  onTabChange: (tab: SettingsTab) => void;
  children: ReactNode;
}) {
  const tabs = [
    { id: "general", icon: SlidersHorizontal, label: t.settings.general },
    { id: "security", icon: ShieldCheck, label: t.settings.security },
    { id: "drivers", icon: Coffee, label: t.settings.driverManagement },
    { id: "storage", icon: HardDrive, label: t.settings.storageTab, title: t.settings.storagePerformance },
    { id: "about", icon: Info, label: t.settings.about }
  ] as const;
  const index = tabs.findIndex((item) => item.id === tab);
  return (
    <section className="settings-page capsule-dock-host">
      <CapsuleDock panelId="settings-content" label={t.nav.settings} tabs={tabs} index={index}
        scrollSelector=".settings-stack" onChange={(next) => onTabChange(tabs[next].id)} />
      <div id="settings-content" role="tabpanel" aria-labelledby={`settings-content-tab-${index}`}>
        {children}
      </div>
    </section>
  );
}

export function SettingsView({
  t,
  locale,
  theme,
  effectiveTheme,
  server,
  settings,
  autoStartStatus,
  busy,
  jdbcBusy,
  jreCheckBusy,
  tab,
  auditEvents,
  jdbcStatus,
  jdbcStorageStatus,
  jdbcInstallProgress,
  jdbcRuntimeProgress,
  policySql,
  policyKind,
  policyResult,
  updaterEnabled,
  updateState,
  onCheckUpdate,
  onUpdate,
  onOpenProjectReleases,
  onOpenGithubAccelerationProvider,
  onOpenAudit,
  onTabChange,
  onRefreshJdbcStatus,
  onInstallJdbcRuntime,
  onRemoveJdbcRuntime,
  onCheckJdbcRuntimeUpdate,
  onRefreshJdbcStorageStatus,
  onClearJdbcCache,
  onOpenDataDirectory,
  onOpenDebugLogFolder,
  onInstallJdbcDriver,
  onImportJdbcDriver,
  onDeleteJdbcDriver,
  onStopJdbcDriverRuntime,
  onThemeChange,
  onPolicyKindChange,
  onSqlChange,
  onPolicyCheck,
  onSaveServer,
  onSaveSettings,
  onExportConnections,
  onImportConnections,
  onOpenProjectHomepage,
  onOpenProjectSite,
  onOpenProjectChangelog
}: {
  t: I18nMessages;
  locale: Locale;
  theme: ThemeMode;
  effectiveTheme: EffectiveTheme;
  server: ServerConfig;
  settings: SettingsConfig;
  autoStartStatus: AppSnapshot["auto_start_status"];
  busy: boolean;
  /** Kept apart from `busy` so a long JDBC or runtime-update operation only
   * disables the drivers and storage panel, not the rest of settings. */
  jdbcBusy: boolean;
  /** The runtime update check is read-only, so it disables nothing but its own
   * button. */
  jreCheckBusy: boolean;
  tab: SettingsTab;
  auditEvents: AuditEvent[];
  jdbcStatus: JdbcStatus | null;
  jdbcStorageStatus: JdbcStorageStatus | null;
  jdbcInstallProgress: JdbcInstallProgress | null;
  jdbcRuntimeProgress: JdbcRuntimeInstallProgress | null;
  policySql: string;
  policyKind: DatabaseType;
  policyResult: PolicyCheckResult | null;
  updaterEnabled: boolean;
  updateState: UpdateState;
  onCheckUpdate: () => void;
  onUpdate: () => void;
  onOpenProjectReleases: () => void;
  onOpenGithubAccelerationProvider: () => void;
  onOpenAudit: () => void;
  onTabChange: (tab: SettingsTab) => void;
  onRefreshJdbcStatus: () => void;
  onInstallJdbcRuntime: () => Promise<boolean>;
  onRemoveJdbcRuntime: () => Promise<boolean>;
  onCheckJdbcRuntimeUpdate: () => Promise<string | null>;
  onRefreshJdbcStorageStatus: () => void;
  onClearJdbcCache: (selection: JdbcCacheSelection) => Promise<boolean>;
  onOpenDataDirectory: () => void;
  onOpenDebugLogFolder: () => void;
  onInstallJdbcDriver: (input: InstallJdbcDriverInput) => Promise<boolean>;
  onImportJdbcDriver: (input: ImportJdbcDriverInput) => Promise<boolean>;
  onDeleteJdbcDriver: (bundleId: string) => void;
  onStopJdbcDriverRuntime: (bundleId: string) => Promise<boolean>;
  onThemeChange: (theme: ThemeMode) => void;
  onPolicyKindChange: (kind: DatabaseType) => void;
  onSqlChange: (sql: string) => void;
  onPolicyCheck: () => void;
  onSaveServer: (server: ServerConfig) => Promise<boolean>;
  onSaveSettings: (settings: SettingsConfig, applyAutoStart?: boolean) => Promise<void>;
  onExportConnections: (password: string | null) => void;
  onImportConnections: () => void;
  onOpenProjectHomepage: () => void;
  onOpenProjectSite: () => void;
  /** Without a version the changelog opens at its top; the About badge
   * anchors to the running version only for release builds. */
  onOpenProjectChangelog: (version?: string | null) => void;
}) {
  const [serverDraft, setServerDraft] = useState(server);
  const [settingsDraft, setSettingsDraft] = useState(settings);
  const [serverPortDraft, setServerPortDraft] = useState(String(server.port));
  const [pluginPortDraft, setPluginPortDraft] = useState(String(server.plugin_port));
  const serverDraftDirty = useRef(false);
  const settingsDraftDirty = useRef(false);
  const [policyDialogOpen, setPolicyDialogOpen] = useState(false);
  const [exportPasswordOpen, setExportPasswordOpen] = useState(false);
  const [exportDialogOpen, setExportDialogOpen] = useState(false);
  const [exportAcknowledged, setExportAcknowledged] = useState(false);
  const [bearerWarningOpen, setBearerWarningOpen] = useState(false);
  const [versionTaps, setVersionTaps] = useState(0);
  const [debugOptionsVisible, setDebugOptionsVisible] = useState(false);
  const [debugLogConfirmOpen, setDebugLogConfirmOpen] = useState(false);
  const scrollFadeRef = useScrollFade();
  // Mirrors the condition that labels the update card "local build"; such a
  // build is never published on the changelog site, so it gets no changelog link.
  const isLocalBuild = !updaterEnabled || updateState.kind === "disabled";

  function resetServerDraft() {
    serverDraftDirty.current = false;
    setServerDraft(server);
    setServerPortDraft(String(server.port));
    setPluginPortDraft(String(server.plugin_port));
  }

  async function saveListenPort(field: "port" | "plugin_port", value: string) {
    const number = Number(value);
    const port = value.trim() && Number.isInteger(number) ? Math.max(1, Math.min(65535, number)) : server[field];
    if (port === server[field]) {
      resetServerDraft();
      return;
    }
    const next = { ...serverDraft, [field]: port };
    (field === "port" ? setServerPortDraft : setPluginPortDraft)(String(port));
    setServerDraft(next);
    if (!await onSaveServer(next)) resetServerDraft();
  }

  useEffect(() => {
    setServerDraft((current) => {
      if (!serverDraftDirty.current) return server;
      const saved = current.host === server.host
        && current.port === server.port
        && current.plugin_port === server.plugin_port
        && current.require_token === server.require_token;
      if (saved) serverDraftDirty.current = false;
      return saved ? server : current;
    });
    if (!serverDraftDirty.current) {
      setServerPortDraft(String(server.port));
      setPluginPortDraft(String(server.plugin_port));
    }
  }, [server]);
  useEffect(() => {
    setSettingsDraft((current) => {
      if (!settingsDraftDirty.current) return settings;
      const saved = current.audit_retention_days === settings.audit_retention_days
        && current.audit_redact_sql_literals === settings.audit_redact_sql_literals
        && current.auto_check_updates === settings.auto_check_updates
        && current.github_acceleration === settings.github_acceleration
        && current.auto_start_mcp === settings.auto_start_mcp
        && current.auto_run_mcp === settings.auto_run_mcp
        && current.auto_lightweight_mode === settings.auto_lightweight_mode
        && current.mcp_activity_effects === settings.mcp_activity_effects
        && current.language === settings.language
        && (current.jdbc_java_home ?? null) === (settings.jdbc_java_home ?? null)
        && current.auto_circuit_breaker === settings.auto_circuit_breaker
        && current.auto_circuit_breaker_window_minutes === settings.auto_circuit_breaker_window_minutes
        && current.auto_circuit_breaker_threshold === settings.auto_circuit_breaker_threshold
        && current.security_alert_popup_enabled === settings.security_alert_popup_enabled
        && current.debug_logging_enabled === settings.debug_logging_enabled;
      if (saved) settingsDraftDirty.current = false;
      return saved ? settings : current;
    });
  }, [settings]);
  useEffect(() => {
    setSettingsDraft((current) => ({ ...current, language: locale }));
  }, [locale]);
  useEffect(() => {
    // Collapse the unlocked debug panel again once the user leaves the About
    // tab while debug logging is off; while logging stays enabled the panel
    // remains visible for quick access to the log folder.
    if (tab !== "about" && !settingsDraft.debug_logging_enabled) {
      setVersionTaps(0);
      setDebugOptionsVisible(false);
    }
  }, [tab, settingsDraft.debug_logging_enabled]);
  // Lightweight mode destroys the whole frontend, which resets the unlock
  // state. When debug logging is already running, restore the panel without
  // the hidden version-badge gesture so users keep control over it.
  const debugPanelAutoShown = useRef(false);
  useEffect(() => {
    if (debugPanelAutoShown.current) return;
    debugPanelAutoShown.current = true;
    if (settings.debug_logging_enabled) {
      setDebugOptionsVisible(true);
    }
    // Runs once per frontend mount on purpose.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings.debug_logging_enabled]);

  const blockedCutoff = Date.now() - 24 * 60 * 60 * 1000;
  const blockedLast24Hours = auditEvents.filter((event) => (
    event.status === "denied" && new Date(event.timestamp).getTime() >= blockedCutoff
  )).length;
  const oldestAuditEvent = auditEvents[auditEvents.length - 1];
  const blockedPossiblyTruncated = auditEvents.length >= AUDIT_LIST_LIMIT
    && Boolean(oldestAuditEvent && new Date(oldestAuditEvent.timestamp).getTime() >= blockedCutoff);
  const bearerAuthEnabled = server.require_token;

  return (
    <SettingsLayout t={t} tab={tab} onTabChange={onTabChange}>

      {/* Key each tab's root by the tab id: without it React keeps the same
          scroll container when moving between the general/security/about
          branches, so a freshly opened tab inherits the previous scroll offset. */}
      {tab === "general" ? (
        <div key={tab} ref={scrollFadeRef} className="settings-stack" onScroll={updateScrollFade}>
          <section className="panel">
            <h2>{t.settings.servicePolicy}</h2>
            <div className="form-grid settings-grid">
              <Field label={t.settings.listenHost}>
                <input
                  value={serverDraft.host}
                  disabled={busy}
                  onChange={(event) => {
                    serverDraftDirty.current = true;
                    setServerDraft({ ...serverDraft, host: event.target.value });
                  }}
                  onBlur={async (event) => {
                    const host = event.currentTarget.value.trim().toLowerCase();
                    if (host === server.host) return resetServerDraft();
                    const next = { ...serverDraft, host };
                    setServerDraft(next);
                    if (!await onSaveServer(next)) resetServerDraft();
                  }}
                />
              </Field>
              <Field label={t.settings.mcpListenPort}>
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={serverPortDraft}
                  disabled={busy}
                  onChange={(event) => {
                    serverDraftDirty.current = true;
                    setServerPortDraft(event.target.value);
                  }}
                  onBlur={(event) => void saveListenPort("port", event.currentTarget.value)}
                />
              </Field>
              <Field label={t.settings.pluginListenPort}>
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={pluginPortDraft}
                  disabled={busy}
                  onChange={(event) => {
                    serverDraftDirty.current = true;
                    setPluginPortDraft(event.target.value);
                  }}
                  onBlur={(event) => void saveListenPort("plugin_port", event.currentTarget.value)}
                />
              </Field>
              <div className="field">
                <span>{t.settings.accessControl}</span>
                <SwitchField label={t.settings.requireBearer} checked={serverDraft.require_token} disabled={busy} onCheckedChange={(checked) => {
                  if (!checked) {
                    setBearerWarningOpen(true);
                    return;
                  }
                  const next = { ...serverDraft, require_token: checked };
                  serverDraftDirty.current = true;
                  setServerDraft(next);
                  void onSaveServer(next).then((saved) => { if (!saved) resetServerDraft(); });
                }} />
              </div>
            </div>
          </section>

          <section className="panel">
            <h2>{t.settings.display}</h2>
            <div className="form-grid settings-grid">
              <Field label={t.settings.language}>
                <select
                  value={locale}
                  onChange={(event) => {
                    const language = normalizeLocale(event.target.value);
                    const next = { ...settingsDraft, language };
                    settingsDraftDirty.current = true;
                    setSettingsDraft(next);
                    onSaveSettings(next);
                  }}
                  disabled={busy}
                >
                  {languageOptions.map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.nativeLabel}
                    </option>
                  ))}
                </select>
              </Field>
              <div className="field">
                <span>{t.settings.interfaceEffects}</span>
                <SwitchField label={t.settings.mcpActivityEffects} checked={settingsDraft.mcp_activity_effects} disabled={busy} onCheckedChange={(checked) => {
                  const next = { ...settingsDraft, mcp_activity_effects: checked };
                  settingsDraftDirty.current = true;
                  setSettingsDraft(next);
                  onSaveSettings(next);
                }} />
              </div>
              <div className="field span-all">
                <span id="settings-theme-mode-label">{t.settings.theme}</span>
                <ThemeModeControl
                  t={t}
                  theme={theme}
                  effectiveTheme={effectiveTheme}
                  labelledBy="settings-theme-mode-label"
                  disabled={busy}
                  onChange={onThemeChange}
                />
              </div>
            </div>
          </section>

          <section className="panel">
            <h2>{t.settings.startup}</h2>
            <div className="form-grid settings-grid">
              <div className="field">
                <span>{t.settings.autoStart}</span>
                <SwitchField label={t.settings.autoStartMcp} checked={autoStartStatus === "enabled"} disabled={busy} onCheckedChange={(checked) => {
                  const next = { ...settingsDraft, auto_start_mcp: checked };
                  settingsDraftDirty.current = true;
                  setSettingsDraft(next);
                  onSaveSettings(next, true);
                }} />
              </div>
              <div className="field">
                <span>{t.settings.mcpService}</span>
                <SwitchField
                  label={t.settings.autoRunMcp}
                  tooltip={settingsDraft.auto_start_mcp ? t.settings.autoRunMcpLockedHint : undefined}
                  checked={settingsDraft.auto_run_mcp || settingsDraft.auto_start_mcp}
                  disabled={busy || settingsDraft.auto_start_mcp}
                  onCheckedChange={(checked) => {
                    const next = { ...settingsDraft, auto_run_mcp: checked };
                    settingsDraftDirty.current = true;
                    setSettingsDraft(next);
                    onSaveSettings(next);
                  }}
                />
              </div>
              <div className="field">
                <span>{t.settings.lightweightMode}</span>
                <SwitchField label={t.settings.autoLightweightMode} tooltip={t.settings.autoLightweightModeHint} checked={settingsDraft.auto_lightweight_mode} disabled={busy} onCheckedChange={(checked) => {
                  const next = { ...settingsDraft, auto_lightweight_mode: checked };
                  settingsDraftDirty.current = true;
                  setSettingsDraft(next);
                  onSaveSettings(next);
                }} />
              </div>
            </div>
          </section>

          <section className="panel">
            <h2>{t.settings.auditLog}</h2>
            <div className="form-grid settings-grid">
              <Field label={t.settings.auditRetentionDays}>
                <select
                  value={String(settingsDraft.audit_retention_days)}
                  disabled={busy}
                  onChange={(event) => {
                    const next = { ...settingsDraft, audit_retention_days: Number(event.target.value) };
                    settingsDraftDirty.current = true;
                    setSettingsDraft(next);
                    onSaveSettings(next);
                  }}
                >
                  {AUDIT_RETENTION_DAY_OPTIONS.map((days) => (
                    <option key={days} value={days}>{formatMessage(t.settings.auditRetentionDaysOption, { days })}</option>
                  ))}
                </select>
              </Field>
              <div className="field">
                <span>{t.settings.auditPrivacy}</span>
                <SwitchField label={t.settings.auditRedactSql} checked={settingsDraft.audit_redact_sql_literals} disabled={busy} onCheckedChange={(checked) => {
                  const next = { ...settingsDraft, audit_redact_sql_literals: checked };
                  settingsDraftDirty.current = true;
                  setSettingsDraft(next);
                  onSaveSettings(next);
                }} />
              </div>
            </div>
          </section>

          <Dialog.Root
            open={exportDialogOpen}
            onOpenChange={(open) => {
              setExportDialogOpen(open);
              if (!open) setExportAcknowledged(false);
            }}
          >
            <section className="panel transfer-panel">
              <h2>{t.settings.importExport}</h2>
              <div className="transfer-actions">
                <button type="button" className="transfer-action" disabled={busy} onClick={onImportConnections}>
                  <span className="transfer-action-copy">
                    <strong>{t.settings.importConnections}</strong>
                    <span>{t.settings.importConnectionsDescription}</span>
                  </span>
                  <span className="transfer-action-icon" aria-hidden="true"><FileUp size={18} /></span>
                </button>
                <button type="button" className="transfer-action" disabled={busy} onClick={() => setExportPasswordOpen(true)}>
                  <span className="transfer-action-copy">
                    <strong>{t.settings.exportConnections}</strong>
                    <span>{t.settings.exportConnectionsDescription}</span>
                  </span>
                  <span className="transfer-action-icon" aria-hidden="true"><FileDown size={18} /></span>
                </button>
              </div>
            </section>
            <Dialog.Portal>
              <Dialog.Overlay className="dialog-overlay" />
              <Dialog.Content className="policy-dialog transfer-dialog">
                <div className="dialog-titlebar">
                  <div>
                    <Dialog.Title>{t.settings.exportWarningTitle}</Dialog.Title>
                    <Dialog.Description>{t.settings.exportWarningDescription}</Dialog.Description>
                  </div>
                  <Dialog.Close asChild>
                    <button type="button" className="icon-button" aria-label={t.common.close}>
                      <X size={18} />
                    </button>
                  </Dialog.Close>
                </div>
                <div className="transfer-warning">
                  <div className="transfer-warning-icon"><AlertTriangle size={22} /></div>
                  <ul>
                    <li>{t.settings.exportWarningAccess}</li>
                    <li>{t.settings.exportWarningLocation}</li>
                    <li>{t.settings.exportWarningCleanup}</li>
                  </ul>
                </div>
                <label className="transfer-acknowledgement">
                  <input
                    type="checkbox"
                    checked={exportAcknowledged}
                    onChange={(event) => setExportAcknowledged(event.target.checked)}
                  />
                  <span>{t.settings.exportAcknowledgement}</span>
                </label>
                <footer className="transfer-dialog-actions">
                  <Dialog.Close asChild>
                    <button type="button" className="button ghost">{t.common.cancel}</button>
                  </Dialog.Close>
                  <button
                    type="button"
                    className="button danger-solid"
                    disabled={!exportAcknowledged || busy}
                    onClick={() => {
                      setExportDialogOpen(false);
                      setExportAcknowledged(false);
                      onExportConnections(null);
                    }}
                  >
                    <FileDown size={16} />
                    {t.settings.confirmExport}
                  </button>
                </footer>
              </Dialog.Content>
            </Dialog.Portal>
          </Dialog.Root>

          {exportPasswordOpen ? (
            <EncryptionPasswordDialog
              t={t}
              mode="export"
              busy={busy}
              onSubmit={(password) => {
                setExportPasswordOpen(false);
                onExportConnections(password);
              }}
              onRequestPlaintext={() => {
                setExportPasswordOpen(false);
                setExportDialogOpen(true);
              }}
              onCancel={() => setExportPasswordOpen(false)}
            />
          ) : null}

          <Dialog.Root
            open={bearerWarningOpen}
            onOpenChange={(open) => {
              if (!busy) setBearerWarningOpen(open);
            }}
          >
            <Dialog.Portal>
              <Dialog.Overlay className="dialog-overlay" />
              <Dialog.Content className="policy-dialog transfer-dialog">
                <div className="dialog-titlebar">
                  <div>
                    <Dialog.Title>{t.settings.bearerWarningTitle}</Dialog.Title>
                    <Dialog.Description>{t.settings.bearerWarningDescription}</Dialog.Description>
                  </div>
                  <Dialog.Close asChild>
                    <button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}>
                      <X size={18} />
                    </button>
                  </Dialog.Close>
                </div>
                <div className="transfer-warning">
                  <div className="transfer-warning-icon"><ShieldAlert size={22} /></div>
                  <ul>
                    <li>{t.settings.bearerWarningSecurity}</li>
                    <li>{t.settings.bearerWarningAccessControl}</li>
                  </ul>
                </div>
                <footer className="transfer-dialog-actions">
                  <Dialog.Close asChild>
                    <button type="button" className="button ghost" disabled={busy}>{t.common.cancel}</button>
                  </Dialog.Close>
                  <button
                    type="button"
                    className="button danger-solid"
                    disabled={busy}
                    onClick={async () => {
                      const next = { ...serverDraft, require_token: false };
                      serverDraftDirty.current = true;
                      setServerDraft(next);
                      const saved = await onSaveServer(next);
                      if (saved) {
                        setBearerWarningOpen(false);
                      } else {
                        resetServerDraft();
                      }
                    }}
                  >
                    <ShieldOff size={16} />
                    {t.settings.confirmDisableBearer}
                  </button>
                </footer>
              </Dialog.Content>
            </Dialog.Portal>
          </Dialog.Root>
        </div>
      ) : tab === "security" ? (
        <div key={tab} ref={scrollFadeRef} className="settings-stack" onScroll={updateScrollFade}>
          <Dialog.Root open={policyDialogOpen} onOpenChange={setPolicyDialogOpen}>
            <section className={clsx("security-hero", blockedLast24Hours > 0 && "alerted")}>
              <div className="security-hero-core">
                <span className="security-hero-emblem">{blockedLast24Hours > 0 ? <ShieldAlert size={22} /> : <ShieldCheck size={22} />}</span>
                <div>
                  <span className="security-hero-label">
                    {t.settings.securityBlockedLabel}
                    <IconTooltip label={t.settings.securityBlockedDetailHint}>
                      <button type="button" className="switch-info" aria-label={t.settings.securityBlockedDetailHint}>
                        <Info size={13} />
                      </button>
                    </IconTooltip>
                  </span>
                  <strong>
                    {blockedLast24Hours}
                    <small> {t.settings.securityBlockedUnit}</small>
                    {blockedPossiblyTruncated && (
                      <IconTooltip label={t.settings.securityBlockedTruncatedHint}>
                        <span className="call-count-overflow" role="img" aria-label={t.settings.securityBlockedTruncatedHint} tabIndex={0}>
                          <Plus size={10} strokeWidth={2.5} />
                        </span>
                      </IconTooltip>
                    )}
                  </strong>
                </div>
              </div>
              <div className="security-hero-actions">
                <Dialog.Trigger asChild>
                  <button type="button" className="button primary" disabled={busy}>
                    <SearchCheck size={16} />
                    {t.settings.policyConsole}
                  </button>
                </Dialog.Trigger>
                <button type="button" className="button ghost" onClick={onOpenAudit}>
                  <FileText size={16} />
                  {t.settings.securityViewAudit}
                </button>
              </div>
            </section>

            <section className="panel">
              <div className="panel-header">
                <h2 className={clsx("defense-state", !bearerAuthEnabled && "warning")}>
                  <span className="defense-state-dot" />
                  {bearerAuthEnabled ? t.settings.securityDefenseActive : t.settings.securityDefensePartial}
                </h2>
              </div>
              <ul className="defense-list">
                <li>
                  <span className="defense-icon"><Network size={16} /></span>
                  <div>
                    <strong>{t.settings.securityLayerNetwork}</strong>
                    <p>{t.settings.securityLayerNetworkDesc}</p>
                  </div>
                  <span className="defense-index">L1</span>
                </li>
                <li className={clsx(!bearerAuthEnabled && "defense-item-warning")}>
                  <span className="defense-icon"><KeyRound size={16} /></span>
                  <div>
                    <strong>
                      {t.settings.securityLayerAuth}
                      {!bearerAuthEnabled && <span className="defense-item-badge">{t.settings.securityLayerAuthOffBadge}</span>}
                    </strong>
                    <p>{bearerAuthEnabled ? t.settings.securityLayerAuthDesc : t.settings.securityLayerAuthOffDesc}</p>
                  </div>
                  <span className="defense-index">L2</span>
                </li>
                <li>
                  <span className="defense-icon"><ShieldCheck size={16} /></span>
                  <div>
                    <strong>{t.settings.securityLayerSyntax}</strong>
                    <p>{t.settings.securityLayerSyntaxDesc}</p>
                  </div>
                  <span className="defense-index">L3</span>
                </li>
                <li>
                  <span className="defense-icon"><Database size={16} /></span>
                  <div>
                    <strong>{t.settings.securityLayerDatabase}</strong>
                    <p>{t.settings.securityLayerDatabaseDesc}</p>
                  </div>
                  <span className="defense-index">L4</span>
                </li>
                <li>
                  <span className="defense-icon"><Gauge size={16} /></span>
                  <div>
                    <strong>{t.settings.securityLayerResource}</strong>
                    <p>{t.settings.securityLayerResourceDesc}</p>
                  </div>
                  <span className="defense-index">L5</span>
                </li>
                <li>
                  <span className="defense-icon"><FileText size={16} /></span>
                  <div>
                    <strong>{t.settings.securityLayerAudit}</strong>
                    <p>{t.settings.securityLayerAuditDesc}</p>
                  </div>
                  <span className="defense-index">L6</span>
                </li>
              </ul>
              <ul className="security-list defense-notice">
                <li className="security-warning"><AlertTriangle size={16} /> {t.settings.securityWarning}</li>
              </ul>
            </section>

            <section className="panel">
              <h2>{t.settings.circuitBreaker}</h2>
              <div className="form-grid settings-grid">
                <div className="field span-all">
                  <span>{t.settings.circuitBreaker}</span>
                  <SwitchField
                    label={t.settings.circuitBreakerToggle}
                    tooltip={t.settings.circuitBreakerToggleHint}
                    checked={settingsDraft.auto_circuit_breaker}
                    disabled={busy || !bearerAuthEnabled}
                    onCheckedChange={(checked) => {
                      const next = { ...settingsDraft, auto_circuit_breaker: checked };
                      settingsDraftDirty.current = true;
                      setSettingsDraft(next);
                      onSaveSettings(next);
                    }}
                  />
                </div>
                <Field label={t.settings.circuitBreakerWindow}>
                  <select
                    value={String(settingsDraft.auto_circuit_breaker_window_minutes)}
                    disabled={busy || !bearerAuthEnabled || !settingsDraft.auto_circuit_breaker}
                    onChange={(event) => {
                      const next = { ...settingsDraft, auto_circuit_breaker_window_minutes: Number(event.target.value) };
                      settingsDraftDirty.current = true;
                      setSettingsDraft(next);
                      onSaveSettings(next);
                    }}
                  >
                    {[1, 5, 10, 30, 60].map((minutes) => (
                      <option key={minutes} value={minutes}>{formatMessage(t.settings.circuitBreakerWindowOption, { minutes })}</option>
                    ))}
                  </select>
                </Field>
                <Field label={t.settings.circuitBreakerThreshold}>
                  <select
                    value={String(settingsDraft.auto_circuit_breaker_threshold)}
                    disabled={busy || !bearerAuthEnabled || !settingsDraft.auto_circuit_breaker}
                    onChange={(event) => {
                      const next = { ...settingsDraft, auto_circuit_breaker_threshold: Number(event.target.value) };
                      settingsDraftDirty.current = true;
                      setSettingsDraft(next);
                      onSaveSettings(next);
                    }}
                  >
                    {[3, 5, 10, 20, 50].map((count) => (
                      <option key={count} value={count}>{formatMessage(t.settings.circuitBreakerThresholdOption, { count })}</option>
                    ))}
                  </select>
                </Field>
              </div>
              <ul className="security-list circuit-note">
                <li className="security-info">
                  <Info size={16} />
                  {bearerAuthEnabled ? t.settings.circuitBreakerNote : t.settings.circuitBreakerRequiresBearer}
                </li>
              </ul>
            </section>

            <section className="panel">
              <h2>{t.settings.securityAlertPopup}</h2>
              <div className="form-grid settings-grid">
                <div className="field span-all">
                  <span>{t.settings.securityAlertPopupField}</span>
                  <SwitchField
                    label={t.settings.securityAlertPopupToggle}
                    tooltip={t.settings.securityAlertPopupHint}
                    checked={settingsDraft.security_alert_popup_enabled}
                    disabled={busy}
                    onCheckedChange={(checked) => {
                      const next = { ...settingsDraft, security_alert_popup_enabled: checked };
                      settingsDraftDirty.current = true;
                      setSettingsDraft(next);
                      onSaveSettings(next);
                    }}
                  />
                </div>
              </div>
            </section>

            <Dialog.Portal>
              <Dialog.Overlay className="dialog-overlay" />
              <Dialog.Content className="policy-dialog">
                <div className="dialog-titlebar">
                  <div>
                    <Dialog.Title>{t.settings.policyConsole}</Dialog.Title>
                    <Dialog.Description>{t.settings.policyDescription}</Dialog.Description>
                  </div>
                  <Dialog.Close asChild>
                    <button type="button" className="icon-button" aria-label={t.common.close}>
                      <X size={18} />
                    </button>
                  </Dialog.Close>
                </div>
                <div className="policy-panel">
                  <div className="policy-toolbar">
                    <Field label={t.settings.sqlDialect}>
                      <select value={policyKind} onChange={(event) => onPolicyKindChange(event.target.value as DatabaseType)}>
                        <option value="mysql">MySQL</option>
                        <option value="postgres">PostgreSQL</option>
                        <option value="sqlite">SQLite</option>
                      </select>
                    </Field>
                    <button type="button" className="button primary" disabled={busy} onClick={onPolicyCheck}>
                      <SearchCheck size={17} />
                      {t.settings.checkSql}
                    </button>
                  </div>
                  <textarea value={policySql} onChange={(event) => onSqlChange(event.target.value)} spellCheck={false} />
                  {policyResult && (
                    <div className={clsx("policy-result", policyResult.allowed ? "allowed" : "denied")}>
                      {policyResult.allowed ? <CheckCircle2 size={18} /> : <AlertTriangle size={18} />}
                      <div>
                        <strong>{policyResult.allowed ? t.settings.allowed : t.settings.denied}</strong>
                        <p>{policyResult.reason}</p>
                        {policyResult.rewritten_sql && <code>{policyResult.rewritten_sql}</code>}
                      </div>
                    </div>
                  )}
                </div>
              </Dialog.Content>
            </Dialog.Portal>
          </Dialog.Root>
        </div>
      ) : tab === "drivers" ? (
        <DriverManagement
          t={t}
          status={jdbcStatus}
          installProgress={jdbcInstallProgress}
          runtimeProgress={jdbcRuntimeProgress}
          settings={settings}
          busy={jdbcBusy || busy}
          runtimeCheckBusy={jreCheckBusy}
          onRefresh={onRefreshJdbcStatus}
          onInstallRuntime={onInstallJdbcRuntime}
          onRemoveRuntime={onRemoveJdbcRuntime}
          onCheckRuntimeUpdate={onCheckJdbcRuntimeUpdate}
          onInstall={onInstallJdbcDriver}
          onImport={onImportJdbcDriver}
          onDelete={onDeleteJdbcDriver}
          onSaveSettings={onSaveSettings}
        />
      ) : tab === "storage" ? (
        <StorageManagement status={jdbcStorageStatus} busy={jdbcBusy} onRefresh={onRefreshJdbcStorageStatus} onClearJdbcCache={onClearJdbcCache} onOpenDataDirectory={onOpenDataDirectory} onStopJdbcDriverRuntime={onStopJdbcDriverRuntime} debugLoggingEnabled={settingsDraft.debug_logging_enabled} t={t} />
      ) : (
        <div key={tab} ref={scrollFadeRef} className="settings-stack" onScroll={updateScrollFade}>
          <div className="about-page">
            <AboutUpdateSection
              identity={(
                <h2 className="about-title">
                  DataNexa
                  <span className="version-badge">
                    <button
                      type="button"
                      className="version-badge-taps"
                      onClick={() => {
                        const next = versionTaps + 1;
                        if (next >= DEBUG_OPTIONS_UNLOCK_TAPS) {
                          setVersionTaps(0);
                          setDebugOptionsVisible(true);
                        } else {
                          setVersionTaps(next);
                        }
                      }}
                    >v{APP_VERSION}</button>
                    <IconTooltip label={t.settings.changelog}>
                      <a
                        className="version-badge-changelog"
                        href={`https://mingozacwu.github.io/datanexa-site/changelog.html${isLocalBuild ? "" : `#v${APP_VERSION}`}`}
                        aria-label={t.settings.changelog}
                        onClick={(event) => {
                          event.preventDefault();
                          onOpenProjectChangelog(isLocalBuild ? undefined : APP_VERSION);
                        }}
                      >
                        <SquareArrowUpRight size={13} />
                      </a>
                    </IconTooltip>
                  </span>
                </h2>
              )}
              t={t}
              enabled={updaterEnabled}
              state={updateState}
              autoCheckUpdates={settingsDraft.auto_check_updates}
              onAutoCheckUpdatesChange={(checked) => {
                const next = { ...settingsDraft, auto_check_updates: checked };
                settingsDraftDirty.current = true;
                setSettingsDraft(next);
                onSaveSettings(next);
              }}
              onCheck={onCheckUpdate}
              onUpdate={onUpdate}
              onOpenProjectReleases={onOpenProjectReleases}
              githubAcceleration={settingsDraft.github_acceleration}
              onGithubAccelerationChange={(checked) => {
                const next = { ...settingsDraft, github_acceleration: checked };
                settingsDraftDirty.current = true;
                setSettingsDraft(next);
                onSaveSettings(next);
              }}
              onOpenAccelerationProvider={onOpenGithubAccelerationProvider}
              onOpenChangelog={onOpenProjectChangelog}
            >
              {debugOptionsVisible && (
                <>
                  <div className="about-pref-tile about-pref-tile-debug">
                    <span className="about-pref-label">
                      <Bug size={14} aria-hidden="true" />
                      {t.settings.debugLogging}
                      <IconTooltip label={t.settings.debugLoggingTooltip}>
                        <button type="button" className="switch-info" aria-label={t.settings.debugLoggingTooltip}>
                          <Info size={13} />
                        </button>
                      </IconTooltip>
                    </span>
                    <span className="debug-log-controls">
                      {settingsDraft.debug_logging_enabled && (
                        <IconTooltip label={t.settings.openDebugLogFolder}>
                          <button
                            type="button"
                            className="debug-log-folder-btn"
                            onClick={onOpenDebugLogFolder}
                            disabled={busy}
                            aria-label={t.settings.openDebugLogFolder}
                          >
                            <FolderOpen size={15} />
                          </button>
                        </IconTooltip>
                      )}
                      <Switch.Root
                        className="switch"
                        checked={settingsDraft.debug_logging_enabled}
                        disabled={busy}
                        aria-label={t.settings.debugLogging}
                        onCheckedChange={(checked) => {
                          if (checked) {
                            setDebugLogConfirmOpen(true);
                            return;
                          }
                          const next = { ...settingsDraft, debug_logging_enabled: false };
                          settingsDraftDirty.current = true;
                          setSettingsDraft(next);
                          onSaveSettings(next);
                        }}
                      >
                        <Switch.Thumb className="switch-thumb" />
                      </Switch.Root>
                    </span>
                  </div>
                  <Dialog.Root open={debugLogConfirmOpen} onOpenChange={setDebugLogConfirmOpen}>
                    <Dialog.Portal>
                      <Dialog.Overlay className="dialog-overlay" />
                      <Dialog.Content className="policy-dialog transfer-dialog">
                        <div className="dialog-titlebar">
                          <div>
                            <Dialog.Title>{t.settings.debugLogConfirmTitle}</Dialog.Title>
                            <Dialog.Description>{t.settings.debugLogConfirmDescription}</Dialog.Description>
                          </div>
                          <Dialog.Close asChild>
                            <button type="button" className="icon-button" aria-label={t.common.close}>
                              <X size={18} />
                            </button>
                          </Dialog.Close>
                        </div>
                        <div className="transfer-warning">
                          <div className="transfer-warning-icon"><AlertTriangle size={22} /></div>
                          <ul>
                            <li>{t.settings.debugLogConfirmTroubleshootOnly}</li>
                            <li>{t.settings.debugLogConfirmPerformance}</li>
                            <li>{t.settings.debugLogConfirmSanitized}</li>
                          </ul>
                        </div>
                        <footer className="transfer-dialog-actions">
                          <Dialog.Close asChild>
                            <button type="button" className="button ghost">{t.common.cancel}</button>
                          </Dialog.Close>
                          <button
                            type="button"
                            className="button danger-solid"
                            onClick={() => {
                              setDebugLogConfirmOpen(false);
                              const next = { ...settingsDraft, debug_logging_enabled: true };
                              settingsDraftDirty.current = true;
                              setSettingsDraft(next);
                              onSaveSettings(next);
                            }}
                          >
                            <Bug size={16} />
                            {t.settings.debugLogConfirmEnable}
                          </button>
                        </footer>
                      </Dialog.Content>
                    </Dialog.Portal>
                  </Dialog.Root>
                </>
              )}
            </AboutUpdateSection>
            <footer className="about-footer">
              <div className="about-footer-links">
                <a
                  className="github-link"
                  href="https://mingozacwu.github.io/datanexa-site/"
                  onClick={(event) => {
                    event.preventDefault();
                    onOpenProjectSite();
                  }}
                >
                  <Home size={16} />
                  {t.settings.officialHomepage}
                </a>
                <a
                  className="github-link"
                  href="https://github.com/MingoZacwu/DataNexa"
                  onClick={(event) => {
                    event.preventDefault();
                    onOpenProjectHomepage();
                  }}
                >
                  <Github size={16} />
                  GitHub
                </a>
              </div>
              <p>(C) 2026 Zachary Wu All Rights Reserved.</p>
            </footer>
          </div>
        </div>
      )}
    </SettingsLayout>
  );
}

function DriverManagement({
  t,
  status,
  installProgress,
  runtimeProgress,
  settings,
  busy,
  runtimeCheckBusy,
  onRefresh,
  onInstallRuntime,
  onRemoveRuntime,
  onCheckRuntimeUpdate,
  onInstall,
  onImport,
  onDelete,
  onSaveSettings
}: {
  t: I18nMessages;
  status: JdbcStatus | null;
  installProgress: JdbcInstallProgress | null;
  runtimeProgress: JdbcRuntimeInstallProgress | null;
  settings: SettingsConfig;
  busy: boolean;
  runtimeCheckBusy: boolean;
  onRefresh: () => void;
  onInstallRuntime: () => Promise<boolean>;
  onRemoveRuntime: () => Promise<boolean>;
  onCheckRuntimeUpdate: () => Promise<string | null>;
  onInstall: (input: InstallJdbcDriverInput) => Promise<boolean>;
  onImport: (input: ImportJdbcDriverInput) => Promise<boolean>;
  onDelete: (bundleId: string) => void;
  onSaveSettings: (settings: SettingsConfig, applyAutoStart?: boolean) => Promise<void>;
}) {
  const [dialogOpen, setDialogOpen] = useState(false);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [displayName, setDisplayName] = useState("");
  const [coordinate, setCoordinate] = useState("");
  const [repositoryUrl, setRepositoryUrl] = useState("https://repo.maven.apache.org/maven2/");
  const [customRepository, setCustomRepository] = useState("");
  const [localDialogOpen, setLocalDialogOpen] = useState(false);
  const [localDisplayName, setLocalDisplayName] = useState("");
  const [localPaths, setLocalPaths] = useState<string[]>([]);
  const [runtimeUpdate, setRuntimeUpdate] = useState<string | null>(null);
  const [runtimeRemoveDialogOpen, setRuntimeRemoveDialogOpen] = useState(false);
  const scrollFadeRef = useScrollFade();

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const installed = await onInstall({
      display_name: displayName,
      maven_coordinate: coordinate,
      repository_url: repositoryUrl === "custom" ? customRepository : repositoryUrl
    });
    if (installed) {
      setDialogOpen(false);
      setDisplayName("");
      setCoordinate("");
    }
  }

  async function chooseLocalJars() {
    const selected = await open({
      title: t.settings.selectJdbcJars,
      multiple: true,
      filters: [{ name: "JAR", extensions: ["jar"] }]
    });
    const paths = Array.isArray(selected) ? selected : typeof selected === "string" ? [selected] : [];
    if (paths.length) {
      setLocalPaths(paths);
      if (!localDisplayName) setLocalDisplayName(paths[0].split(/[\\/]/).pop()?.replace(/\.jar$/i, "") ?? "JDBC driver");
    }
  }

  async function submitLocal(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const imported = await onImport({ display_name: localDisplayName, paths: localPaths });
    if (imported) {
      setLocalDialogOpen(false);
      setLocalDisplayName("");
      setLocalPaths([]);
    }
  }

  const runtime = status?.runtime;

  async function chooseExternalRuntime() {
    const selected = await open({
      title: t.settings.selectJavaRuntime,
      directory: true,
      multiple: false
    });
    if (typeof selected !== "string") return;
    await onSaveSettings({ ...settings, jdbc_java_home: selected });
    onRefresh();
  }

  async function useManagedRuntime() {
    await onSaveSettings({ ...settings, jdbc_java_home: null });
    onRefresh();
  }

  async function checkManagedRuntimeUpdate() {
    setRuntimeUpdate(await onCheckRuntimeUpdate());
  }

  async function installManagedRuntime() {
    if (await onInstallRuntime()) setRuntimeUpdate(null);
  }

  async function removeManagedRuntime() {
    if (await onRemoveRuntime()) {
      setRuntimeUpdate(null);
      setRuntimeRemoveDialogOpen(false);
    }
  }

  return (
    <div ref={scrollFadeRef} className="settings-stack driver-management" onScroll={updateScrollFade}>
      <section className="panel driver-runtime-panel">
        <div className="driver-section-heading">
          <div>
            <h2>{t.settings.jdbcRuntime}</h2>
          </div>
          <div className="runtime-heading-actions">
            <IconTooltip label={t.settings.selectJavaRuntime}>
              <button type="button" className="icon-button" onClick={() => void chooseExternalRuntime()} disabled={busy} aria-label={t.settings.selectJavaRuntime}>
                <FolderOpen size={17} />
              </button>
            </IconTooltip>
            {!settings.jdbc_java_home && runtime?.source === "managed" && (
              <IconTooltip label={t.settings.checkJdbcRuntimeUpdate}>
                <button type="button" className="icon-button" onClick={() => void checkManagedRuntimeUpdate()} disabled={busy || runtimeCheckBusy} aria-label={t.settings.checkJdbcRuntimeUpdate}>
                  <Download size={17} />
                </button>
              </IconTooltip>
            )}
            {settings.jdbc_java_home && (
              <IconTooltip label={t.settings.useManagedRuntime}>
                <button type="button" className="icon-button" onClick={() => void useManagedRuntime()} disabled={busy} aria-label={t.settings.useManagedRuntime}>
                  <RotateCcw size={17} />
                </button>
              </IconTooltip>
            )}
            {runtime?.managed_version && (
              <IconTooltip label={t.settings.removeJdbcRuntime}>
                <button type="button" className="icon-button danger" onClick={() => setRuntimeRemoveDialogOpen(true)} disabled={busy} aria-label={t.settings.removeJdbcRuntime}>
                  <Trash2 size={17} />
                </button>
              </IconTooltip>
            )}
            <IconTooltip label={t.common.refresh}>
              <button type="button" className="icon-button" onClick={onRefresh} disabled={busy} aria-label={t.common.refresh}>
                <RefreshCw size={17} />
              </button>
            </IconTooltip>
          </div>
        </div>
        <div className="runtime-status-row">
          <StatusBadge available={Boolean(runtime?.available)} label={runtime?.available ? t.settings.runtimeAvailable : t.settings.runtimeUnavailable} />
          <code>{runtime?.java_version ?? t.settings.runtimeNotDetected}</code>
          <div className="runtime-status-meta">
            {runtime ? (
              runtime.source !== "unavailable" && (
                <span>{formatMessage(t.settings.runtimeSource, { source: runtimeSourceLabel(t, runtime.source) })}</span>
              )
            ) : (
              <span>{t.settings.runtimeChecking}</span>
            )}
            {runtime && !settings.jdbc_java_home && !runtime.available && (
              <button type="button" className="button primary runtime-status-action" onClick={() => void installManagedRuntime()} disabled={busy}>
                <Download size={16} />
                {t.settings.installJdbcRuntime}
              </button>
            )}
            {!settings.jdbc_java_home && runtime?.available && runtimeUpdate && (
              <button type="button" className="button primary runtime-status-action" onClick={() => void installManagedRuntime()} disabled={busy}>
                <Download size={16} />
                {formatMessage(t.settings.updateJdbcRuntime, { version: runtimeUpdate })}
              </button>
            )}
          </div>
        </div>
        {runtimeProgress && <JdbcRuntimeProgressView t={t} progress={runtimeProgress} />}
        <Dialog.Root open={runtimeRemoveDialogOpen} onOpenChange={(open) => !busy && setRuntimeRemoveDialogOpen(open)}>
          <Dialog.Portal>
            <Dialog.Overlay className="dialog-overlay" />
            <Dialog.Content className="policy-dialog jdbc-remove-dialog">
              <div className="dialog-titlebar">
                <div>
                  <Dialog.Title>{t.settings.removeJdbcRuntimeConfirmTitle}</Dialog.Title>
                  <Dialog.Description>{t.settings.removeJdbcRuntimeConfirm}</Dialog.Description>
                </div>
                <Dialog.Close asChild>
                  <button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}><X size={18} /></button>
                </Dialog.Close>
              </div>
              <footer>
                <Dialog.Close asChild><button type="button" className="button ghost" disabled={busy}>{t.common.cancel}</button></Dialog.Close>
                <button type="button" className="button stop" disabled={busy} onClick={() => void removeManagedRuntime()}>
                  <Trash2 size={16} />
                  {t.settings.removeJdbcRuntime}
                </button>
              </footer>
            </Dialog.Content>
          </Dialog.Portal>
        </Dialog.Root>
      </section>

      <section className="panel">
        <div className="driver-section-heading">
          <div className="jdbc-driver-title">
            <h2>{t.settings.jdbcDrivers}</h2>
            <StatusPill tone="blue" label={t.settings.preview} />
          </div>
          <div className="driver-heading-actions">
            <button type="button" className="button ghost" onClick={() => setLocalDialogOpen(true)} disabled={busy || !runtime?.available}>
              <FileUp size={16} />
              {t.settings.importJdbcDriver}
            </button>
            <button type="button" className="button primary" onClick={() => setDialogOpen(true)} disabled={busy || !runtime?.available}>
            <PackagePlus size={16} />
            {t.settings.installDriver}
            </button>
          </div>
        </div>

        <div className="driver-list">
          {!status ? (
            <div className="empty-state">{t.settings.runtimeChecking}</div>
          ) : status.drivers.length === 0 ? (
            <div className="empty-state">{t.settings.noJdbcDrivers}</div>
          ) : status.drivers.map((driver) => (
            <div className="driver-row" key={driver.bundle_id}>
              <div className="driver-row-main">
                <strong>{driver.display_name}</strong>
                <code>{driver.source === "local" ? t.settings.localDriver : driver.maven_coordinate}</code>
                <span>
                  {driver.driver_classes[0] ?? t.settings.driverClassNotDetected}
                  {" · "}{formatBytes(driver.total_size)}
                </span>
                <div className="driver-capability-row">
                  <span className="driver-capability-label">{t.settings.driverCapLabel}</span>
                  <DriverCapabilities t={t} capabilities={driver.capabilities} />
                </div>
              </div>
              <IconTooltip label={t.settings.deleteDriver}>
                <button type="button" className="icon-button danger" onClick={() => onDelete(driver.bundle_id)} disabled={busy}>
                  <Trash2 size={16} />
                </button>
              </IconTooltip>
            </div>
          ))}
        </div>
      </section>

      <section className="jdbc-assurance-panel">
        <div className="jdbc-assurance-summary">
          <div className="jdbc-assurance-row">
            <div className="jdbc-assurance-icon" aria-hidden="true">
              <ShieldCheck size={16} />
            </div>
            <p>{t.settings.jdbcAssuranceSummary}</p>
          </div>
          <div className="jdbc-assurance-row risk">
            <div className="jdbc-assurance-icon risk" aria-hidden="true">
              <ShieldAlert size={16} />
            </div>
            <p>{t.settings.jdbcRiskSummary}</p>
            <button type="button" className="button ghost jdbc-risk-details-button" onClick={() => setDetailsOpen(true)}>
              {t.settings.jdbcRiskDetails}
            </button>
          </div>
        </div>
      </section>

      <Dialog.Root open={detailsOpen} onOpenChange={setDetailsOpen}>
        <Dialog.Portal>
          <Dialog.Overlay className="dialog-overlay" />
          <Dialog.Content className="policy-dialog jdbc-risk-dialog">
            <div className="dialog-titlebar">
              <div>
                <Dialog.Title>{t.settings.jdbcRiskDetailsTitle}</Dialog.Title>
              </div>
              <Dialog.Close asChild>
                <button type="button" className="icon-button" aria-label={t.common.close}><X size={18} /></button>
              </Dialog.Close>
            </div>
            <div className="jdbc-risk-detail-body">
              <p>{t.settings.jdbcRiskIntro}</p>
              <ul>
                <li>{t.settings.jdbcRiskCompatibility}</li>
                <li>{t.settings.jdbcRiskDialect}</li>
                <li>{t.settings.jdbcRiskResources}</li>
                <li>{t.settings.jdbcRiskDriver}</li>
              </ul>
              <p className="jdbc-risk-detail-recommendation">{t.settings.jdbcRiskRecommendation}</p>
            </div>
            <footer className="jdbc-risk-dialog-footer">
              <Dialog.Close asChild>
                <button type="button" className="button primary">{t.common.close}</button>
              </Dialog.Close>
            </footer>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>

      <Dialog.Root open={dialogOpen} onOpenChange={(open) => !busy && setDialogOpen(open)}>
        <Dialog.Portal>
          <Dialog.Overlay className="dialog-overlay" />
          <Dialog.Content className="policy-dialog jdbc-install-dialog">
            <div className="dialog-titlebar">
              <div>
                <Dialog.Title>{t.settings.installDriver}</Dialog.Title>
                <Dialog.Description>{t.settings.installDriverDescription}</Dialog.Description>
              </div>
              <Dialog.Close asChild>
                <button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}><X size={18} /></button>
              </Dialog.Close>
            </div>
            <form className="jdbc-install-form" onSubmit={submit}>
              {installProgress?.operation === "install" && <JdbcInstallProgressView t={t} progress={installProgress} />}
              <Field label={t.settings.driverDisplayName}>
                <input value={displayName} onChange={(event) => setDisplayName(event.target.value)} maxLength={80} required />
              </Field>
              <Field label={t.settings.mavenCoordinate}>
                <input value={coordinate} onChange={(event) => setCoordinate(event.target.value)} placeholder="groupId:artifactId:version" autoComplete="off" required />
              </Field>
              <Field label={t.settings.mavenRepository}>
                <select value={repositoryUrl} onChange={(event) => setRepositoryUrl(event.target.value)}>
                  <option value="https://repo.maven.apache.org/maven2/">Maven Central</option>
                  <option value="https://maven.aliyun.com/repository/public">Aliyun</option>
                  <option value="https://repo.huaweicloud.com/repository/maven">Huawei Cloud</option>
                  <option value="https://mirrors.cloud.tencent.com/nexus/repository/maven-public">Tencent Cloud</option>
                  <option value="custom">{t.settings.customRepository}</option>
                </select>
              </Field>
              {repositoryUrl === "custom" && <Field label={t.settings.customRepository}><input value={customRepository} onChange={(event) => setCustomRepository(event.target.value)} placeholder="https://repo.example.com/maven-public/" /></Field>}
              <div className="driver-security-note">
                <ShieldAlert size={17} />
                <span>{t.settings.jdbcDriverSecurityNotice}</span>
              </div>
              <footer>
                <Dialog.Close asChild><button type="button" className="button ghost" disabled={busy}>{t.common.cancel}</button></Dialog.Close>
                <button type="submit" className="button primary" disabled={busy || !displayName.trim() || !coordinate.trim() || (repositoryUrl === "custom" && !customRepository.trim())}>{t.settings.installDriver}</button>
              </footer>
            </form>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>

      <Dialog.Root open={localDialogOpen} onOpenChange={(open) => !busy && setLocalDialogOpen(open)}>
        <Dialog.Portal>
          <Dialog.Overlay className="dialog-overlay" />
          <Dialog.Content className="policy-dialog jdbc-install-dialog">
            <div className="dialog-titlebar">
              <div><Dialog.Title>{t.settings.importJdbcDriver}</Dialog.Title><Dialog.Description>{t.settings.importJdbcDriverDescription}</Dialog.Description></div>
              <Dialog.Close asChild><button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}><X size={18} /></button></Dialog.Close>
            </div>
            <form className="jdbc-install-form" onSubmit={submitLocal}>
              {installProgress?.operation === "import" && <JdbcInstallProgressView t={t} progress={installProgress} />}
              <Field label={t.settings.driverDisplayName}><input value={localDisplayName} onChange={(event) => setLocalDisplayName(event.target.value)} maxLength={80} required /></Field>
              <div className="local-driver-picker"><button type="button" className="button ghost" onClick={() => void chooseLocalJars()} disabled={busy}><FolderOpen size={16} />{t.settings.selectJdbcJars}</button><span>{localPaths.length ? `${localPaths.length} ${t.settings.jdbcFilesSelected}` : t.settings.noJdbcFilesSelected}</span></div>
              <Field label={t.settings.jdbcDriverPathPlaceholder}><input value={localPaths.join("; ")} onChange={(event) => setLocalPaths(event.target.value.split(";").map((path) => path.trim()).filter(Boolean))} placeholder="C:\\drivers\\postgresql.jar;C:\\drivers\\lib" /></Field>
              <footer><Dialog.Close asChild><button type="button" className="button ghost" disabled={busy}>{t.common.cancel}</button></Dialog.Close><button type="submit" className="button primary" disabled={busy || !localDisplayName.trim() || localPaths.length === 0}>{t.settings.importJdbcDriver}</button></footer>
            </form>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </div>
  );
}

function JdbcInstallProgressView({ t, progress }: { t: I18nMessages; progress: JdbcInstallProgress }) {
  const percent = progress.progress;
  const label = {
    preparing: t.settings.jdbcInstallPreparing,
    downloading: t.settings.jdbcInstallDownloading,
    copying: t.settings.jdbcInstallCopying,
    verifying: t.settings.jdbcInstallVerifying,
    inspecting: t.settings.jdbcInstallInspecting,
    finalizing: t.settings.jdbcInstallFinalizing
  }[progress.phase];
  return (
    <div className="jdbc-install-progress" aria-live="polite">
      <div className="jdbc-install-progress-heading">
        <span>{label}</span>
        <span>{percent === null ? t.settings.jdbcInstallInProgress : `${percent}%`}</span>
      </div>
      <div className={clsx("update-progress", percent === null && "indeterminate")} role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
        <span style={{ width: percent === null ? "22%" : `${percent}%` }} />
      </div>
    </div>
  );
}

function JdbcRuntimeProgressView({ t, progress }: { t: I18nMessages; progress: JdbcRuntimeInstallProgress }) {
  const percent = progress.progress;
  const label = {
    preparing: t.settings.jdbcRuntimePreparing,
    downloading: t.settings.jdbcRuntimeDownloading,
    verifying: t.settings.jdbcRuntimeVerifying,
    extracting: t.settings.jdbcRuntimeExtracting,
    finalizing: t.settings.jdbcRuntimeFinalizing
  }[progress.phase];
  const downloaded = formatBytes(progress.downloaded_bytes);
  const total = progress.total_bytes ? formatBytes(progress.total_bytes) : null;
  return (
    <div className="jdbc-install-progress jdbc-runtime-progress" aria-live="polite">
      <div className="jdbc-install-progress-heading">
        <span>{label}</span>
        <span>{total ? `${downloaded} / ${total}` : (percent === null ? t.settings.jdbcInstallInProgress : `${percent}%`)}</span>
      </div>
      <div className={clsx("update-progress", percent === null && "indeterminate")} role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
        <span style={{ width: percent === null ? "22%" : `${percent}%` }} />
      </div>
    </div>
  );
}

function StorageManagement({ t, status, busy, onRefresh, onClearJdbcCache, onOpenDataDirectory, onStopJdbcDriverRuntime, debugLoggingEnabled }: { t: I18nMessages; status: JdbcStorageStatus | null; busy: boolean; onRefresh: () => void; onClearJdbcCache: (selection: JdbcCacheSelection) => Promise<boolean>; onOpenDataDirectory: () => void; onStopJdbcDriverRuntime: (bundleId: string) => Promise<boolean>; debugLoggingEnabled: boolean }) {
  const [selectedStorageView, setSelectedStorageView] = useState<"storage" | "resources">("storage");
  const [mavenCacheDialogOpen, setMavenCacheDialogOpen] = useState(false);
  const [cacheSelection, setCacheSelection] = useState<JdbcCacheSelection>({ maven: true, old_runtimes: true, debug_logs: false });
  const [cpuHistory, setCpuHistory] = useState<number[]>([]);
  const refreshRef = useRef(onRefresh);
  const scrollFadeRef = useScrollFade();
  useEffect(() => {
    refreshRef.current = onRefresh;
  }, [onRefresh]);
  useEffect(() => {
    if (!status) refreshRef.current();
    const timer = window.setInterval(() => refreshRef.current(), 5000);
    return () => window.clearInterval(timer);
  }, []);
  const driverCpuPercent = status?.runtimes.reduce((total, runtime) => total + Math.max(0, runtime.cpu_percent), 0) ?? 0;
  const hostCpuPercent = Math.max(0, status?.host.cpu_percent ?? 0);
  const totalCpuPercent = driverCpuPercent + hostCpuPercent;
  const totalMemoryBytes = (status?.host.memory_bytes ?? 0) + (status?.runtimes.reduce((total, runtime) => total + runtime.memory_bytes, 0) ?? 0);
  const hostMemoryBytes = status?.host.memory_bytes ?? 0;
  const driverMemoryBytes = status?.runtimes.reduce((total, runtime) => total + runtime.memory_bytes, 0) ?? 0;
  const memoryPercent = status && status.system_memory_bytes > 0
    ? (totalMemoryBytes / status.system_memory_bytes) * 100
    : 0;
  const systemMemoryTotal = status?.system_memory_bytes ?? 0;
  const systemUsedBytes = status?.system_used_memory_bytes ?? 0;
  const otherUsedBytes = Math.max(0, systemUsedBytes - totalMemoryBytes);
  const memoryBarScale = Math.max(systemMemoryTotal, systemUsedBytes, totalMemoryBytes, 1);
  const memoryUsedWidth = ((totalMemoryBytes + otherUsedBytes) / memoryBarScale) * 100;
  useEffect(() => {
    if (!status) return;
    const nextCpu = status.runtimes.reduce((total, runtime) => total + Math.max(0, runtime.cpu_percent), 0) + Math.max(0, status.host.cpu_percent);
    setCpuHistory((history) => history.length ? [...history.slice(-29), nextCpu] : Array.from({ length: 16 }, () => nextCpu));
  }, [status]);
  const storageBreakdown = status?.items.map((item) => ({
    ...item,
    label: storageItemLabel(t, item.id),
    tone: storageItemTone(item.id),
    ratio: status.total_bytes > 0 ? item.bytes / status.total_bytes : 0
  })) ?? [];
  const storageBreakdownById = new Map(storageBreakdown.map((item) => [item.id, item]));
  const debugLogBytes = status?.items.find((item) => item.id === "logs")?.bytes ?? 0;
  const cacheAllClean = !status?.maven_cache_bytes && !status?.managed_runtime_old_bytes && !debugLogBytes;

  return (
    <div ref={scrollFadeRef} className="settings-stack storage-management" onScroll={updateScrollFade}>
      <section className="panel storage-overview-panel">
        <div className="driver-section-heading">
          <div>
            <h2>{t.settings.storagePerformance}</h2>
          </div>
          <IconTooltip label={t.common.refresh}><button type="button" className="icon-button" onClick={onRefresh} disabled={busy}><RefreshCw size={17} /></button></IconTooltip>
        </div>
        <div className="overview-grid storage-overview-grid">
          <button
            type="button"
            className={clsx("metric-card", "blue", "storage-selector-card", selectedStorageView === "storage" && "selected")}
            onClick={() => setSelectedStorageView("storage")}
            aria-pressed={selectedStorageView === "storage"}
          >
            <div className="metric-icon"><HardDrive size={17} /></div>
            <div>
              <span>{t.settings.spaceTab}</span>
              <strong>{status ? formatBytes(status.total_bytes) : t.settings.runtimeChecking}</strong>
            </div>
          </button>
          <button
            type="button"
            className={clsx("metric-card", "violet", "storage-selector-card", selectedStorageView === "resources" && "selected")}
            onClick={() => setSelectedStorageView("resources")}
            aria-pressed={selectedStorageView === "resources"}
          >
            <div className="metric-icon"><Activity size={17} /></div>
            <div>
              <span>{t.settings.resourceTab}</span>
              <strong>{status ? `${totalCpuPercent.toFixed(1)}%` : t.settings.runtimeChecking}</strong>
            </div>
          </button>
        </div>
      </section>
      {selectedStorageView === "storage" ? (
        <section className="panel storage-details-panel">
          <div className="driver-section-heading">
            <div><h2>{t.settings.storageDetails}</h2></div>
            <div className="runtime-heading-actions">
                <IconTooltip label={t.settings.openDataDirectory}>
                <button type="button" className="icon-button" onClick={onOpenDataDirectory} disabled={busy} aria-label={t.settings.openDataDirectory}>
                  <FolderOpen size={17} />
                </button>
              </IconTooltip>
                <IconTooltip label={t.settings.clearJdbcCache}>
                <button type="button" className="icon-button danger" onClick={() => { setCacheSelection({ maven: Boolean(status?.maven_cache_bytes), old_runtimes: Boolean(status?.managed_runtime_old_bytes), debug_logs: !debugLoggingEnabled && Boolean(status?.items.some((item) => item.id === "logs" && item.bytes > 0)) }); setMavenCacheDialogOpen(true); }} disabled={busy || !status} aria-label={t.settings.clearJdbcCache}>
                  <Trash2 size={17} />
                </button>
              </IconTooltip>
            </div>
          </div>
          {!status ? <div className="empty-state">{t.settings.runtimeChecking}</div> : <>
            <div className="storage-usage-bar" role="img" aria-label={t.settings.storageBreakdownLabel}>{storageBreakdown.map((item) => <span key={item.id} className={clsx("storage-usage-segment", item.tone)} style={{ width: `${item.ratio * 100}%` }} />)}</div>
            <div className="storage-detail-list">{status.items.map((item) => {
              const breakdown = storageBreakdownById.get(item.id);
              return <div className="storage-detail-row" key={item.id}>
                <div className="storage-detail-label">
                  <span className={clsx("storage-breakdown-dot", breakdown?.tone ?? storageItemTone(item.id))} />
                  <strong>{storageItemLabel(t, item.id)}</strong>
                  {breakdown && <span className="storage-percent-badge">{formatPercent(breakdown.ratio)}</span>}
                </div>
                <code title={item.path}>{item.path}</code>
                <span>{formatBytes(item.bytes)}</span>
              </div>;
            })}</div>
            <Dialog.Root open={mavenCacheDialogOpen} onOpenChange={(open) => !busy && setMavenCacheDialogOpen(open)}>
              <Dialog.Portal>
                <Dialog.Overlay className="dialog-overlay" />
                <Dialog.Content className="policy-dialog jdbc-cache-dialog">
                  <div className="dialog-titlebar">
                    <div>
                      <Dialog.Title>{t.settings.clearJdbcCacheConfirmTitle}</Dialog.Title>
                      <Dialog.Description>{t.settings.clearJdbcCacheConfirmDescription}</Dialog.Description>
                    </div>
                    <Dialog.Close asChild>
                      <button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}><X size={18} /></button>
                    </Dialog.Close>
                  </div>
                  <div className="jdbc-cache-options">
                    {cacheAllClean ? (
                      <div className="jdbc-cache-clean">
                        <MopSparklesIcon size={48} />
                        <p>{t.settings.cacheAllClean}</p>
                      </div>
                    ) : <>
                      {status.maven_cache_bytes > 0 && <CacheOption label={t.settings.clearMavenCacheOption} size={status.maven_cache_bytes} checked={cacheSelection.maven} onChange={(checked) => setCacheSelection((value) => ({ ...value, maven: checked }))} />}
                      {status.managed_runtime_old_bytes > 0 && <CacheOption label={t.settings.clearOldRuntimeOption} size={status.managed_runtime_old_bytes} checked={cacheSelection.old_runtimes} onChange={(checked) => setCacheSelection((value) => ({ ...value, old_runtimes: checked }))} />}
                      {debugLogBytes > 0 && <CacheOption label={t.settings.clearDebugLogsOption} size={debugLogBytes} checked={cacheSelection.debug_logs} disabled={debugLoggingEnabled} onChange={(checked) => setCacheSelection((value) => ({ ...value, debug_logs: checked }))} />}
                      <div className="jdbc-cache-total"><span>{t.settings.selectedSpace}</span><strong>{formatBytes((cacheSelection.maven ? status.maven_cache_bytes : 0) + (cacheSelection.old_runtimes ? status.managed_runtime_old_bytes : 0) + (cacheSelection.debug_logs ? debugLogBytes : 0))}</strong></div>
                    </>}
                  </div>
                  <footer>
                    <Dialog.Close asChild><button type="button" className="button ghost" disabled={busy}>{t.common.cancel}</button></Dialog.Close>
                    {!cacheAllClean && (
                      <button type="button" className="button stop" disabled={busy || (!cacheSelection.maven && !cacheSelection.old_runtimes && !cacheSelection.debug_logs)} onClick={() => void onClearJdbcCache(cacheSelection).then((cleared) => cleared && setMavenCacheDialogOpen(false))}>
                        <Trash2 size={16} />
                        {t.settings.confirmClearJdbcCache}
                      </button>
                    )}
                  </footer>
                </Dialog.Content>
              </Dialog.Portal>
            </Dialog.Root>
          </>}
        </section>
      ) : (
        <section className="panel runtime-details-panel">
          <div className="driver-section-heading">
            <div><h2>{t.settings.driverRuntimeUsage}</h2></div>
            <div className="runtime-heading-actions" aria-hidden="true" />
          </div>
          {!status ? <div className="empty-state">{t.settings.runtimeChecking}</div> : <>
            <div className="live-hero">
              <div className="live-hero-grid">
                <div className="live-metric cpu">
                  <div className="live-metric-top">
                    <div>
                      <strong>{totalCpuPercent.toFixed(1)}%</strong>
                      <span>{t.settings.totalCpuUsage}</span>
                    </div>
                  </div>
                  <CpuSparkline values={cpuHistory} />
                  <p>{t.settings.cpuLegendHost} {hostCpuPercent.toFixed(1)}% · {t.settings.cpuLegendDrivers} {driverCpuPercent.toFixed(1)}%</p>
                </div>
                <div className="live-metric memory">
                  <div className="live-metric-top">
                    <div>
                      <strong>{formatBytes(totalMemoryBytes)}</strong>
                      <span>{t.settings.totalMemoryUsage}</span>
                    </div>
                    <em>{memoryPercent.toFixed(1)}%</em>
                  </div>
                  <div
                    className="live-memory-stack"
                    role="img"
                    aria-label={t.settings.totalMemoryUsage}
                    title={`${t.settings.memorySegmentAvailable} · ${formatBytes(Math.max(0, memoryBarScale - totalMemoryBytes - otherUsedBytes))}`}
                  >
                    <div className="live-memory-stack-fill" style={{ width: `${Math.min(100, memoryUsedWidth)}%` }}>
                      <span
                        className="host"
                        style={{ flex: Math.max(hostMemoryBytes, 0.0001) }}
                        title={`${t.settings.memorySegmentHost} · ${formatBytes(hostMemoryBytes)}`}
                      />
                      <span
                        className="drivers"
                        style={{ flex: Math.max(driverMemoryBytes, 0.0001) }}
                        title={`${t.settings.memorySegmentDrivers} · ${formatBytes(driverMemoryBytes)}`}
                      />
                      <span
                        className="system"
                        style={{ flex: Math.max(otherUsedBytes, 0.0001) }}
                        title={`${t.settings.memorySegmentSystem} · ${formatBytes(otherUsedBytes)}`}
                      />
                    </div>
                  </div>
                  <p>{formatBytes(totalMemoryBytes)} / {formatBytes(status.system_memory_bytes)}</p>
                </div>
              </div>
            </div>

            <div className="usage-section">
              <div className="usage-section-heading">
                <div className="permission-icon"><AppWindow size={17} /></div>
                <div>
                  <strong>{t.settings.hostSectionTitle}</strong>
                  <span>{status.host.process_count ? `${t.settings.hostSectionDescription} · ${status.host.process_count} ${t.settings.processes}` : t.settings.hostSectionDescription}</span>
                </div>
              </div>
              {status.host.processes.length ? (
                <div className="usage-process-list">
                  {status.host.processes.map((process) => <ProcessUsageRow key={process.pid} process={process} t={t} />)}
                </div>
              ) : (
                <div className="empty-state compact">{t.settings.notRunning}</div>
              )}
            </div>

            <div className="usage-section">
              <div className="usage-section-heading">
                <div className="permission-icon"><Database size={17} /></div>
                <div>
                  <strong>{t.settings.driverSectionTitle}</strong>
                  <span>{`${status.runtimes.filter((runtime) => runtime.status === "running").length} / ${status.runtimes.length}`}</span>
                </div>
              </div>
              {status.runtimes.length ? (
                <div className="usage-process-list">
                  {status.runtimes.map((runtime) => (
                    <RuntimeUsageRow
                      key={runtime.bundle_id}
                      runtime={runtime}
                      t={t}
                      busy={busy}
                      onStop={onStopJdbcDriverRuntime}
                    />
                  ))}
                </div>
              ) : (
                <div className="runtime-empty-row">
                  <CircleDashed size={16} aria-hidden="true" />
                  <strong>{t.settings.noJdbcRuntimes}</strong>
                  <span className="runtime-empty-dot" aria-hidden="true" />
                  <span className="runtime-empty-hint">{t.settings.noJdbcRuntimesHint}</span>
                </div>
              )}
            </div>
          </>}
        </section>
      )}
    </div>
  );
}

function MopSparklesIcon({ size = 24 }: { size?: number }) {
  return (
    <svg xmlns="http://www.w3.org/2000/svg" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M10 22a3 3 0 01-3-3" />
      <path d="M10 22c2.761 0 5-1.79 5-4-4.42 0-4.08-5-8.5-5a4.501 4.501 0 000 9z" />
      <path d="M10 3H8" />
      <path d="M12.5 11.5 22 2" />
      <path d="M20 13v4" />
      <path d="M22 15h-4" />
      <path d="M4 5v4" />
      <path d="M6 7H2" />
      <path d="m6.98 13.02 2.665-2.664a1.21 1.21 0 011.71 0l2.29 2.288a1.21 1.21 0 010 1.712l-2.088 2.087" />
      <path d="M9 2v2" />
    </svg>
  );
}

function CacheOption({ label, size, checked, disabled = false, onChange }: { label: string; size: number; checked: boolean; disabled?: boolean; onChange: (checked: boolean) => void }) {
  return (
    <label className={clsx("jdbc-cache-option", disabled && "disabled")}>
      <input type="checkbox" checked={checked && !disabled} disabled={disabled} onChange={(event) => onChange(event.target.checked)} />
      <span>{label}</span>
      <strong>{formatBytes(size)}</strong>
    </label>
  );
}

function CpuSparkline({ values }: { values: number[] }) {
  const points = values.length ? values : [0];
  const width = 240;
  const height = 48;
  const max = Math.max(1, ...points);
  const stepX = points.length > 1 ? width / (points.length - 1) : width;
  const coords = points.map((value, index) => {
    const x = index * stepX;
    const y = height - (value / max) * (height - 6) - 3;
    return `${x.toFixed(2)},${y.toFixed(2)}`;
  });
  const line = `M ${coords.join(" L ")}`;
  const area = `${line} L ${width},${height} L 0,${height} Z`;

  return (
    <svg className="cpu-sparkline" viewBox={`0 0 ${width} ${height}`} preserveAspectRatio="none" aria-hidden="true">
      <defs>
        <linearGradient id="cpu-spark-fill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="var(--blue)" stopOpacity="0.28" />
          <stop offset="100%" stopColor="var(--blue)" stopOpacity="0.02" />
        </linearGradient>
      </defs>
      <path d={area} fill="url(#cpu-spark-fill)" />
      <path d={line} fill="none" stroke="var(--blue)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

function RuntimeUsageRow({ runtime, t, busy, onStop }: { runtime: JdbcDriverRuntimeInfo; t: I18nMessages; busy: boolean; onStop: (bundleId: string) => Promise<boolean> }) {
  const healthLabel = runtime.health === "healthy" ? t.settings.healthy : runtime.health === "stopped" ? t.settings.stopped : t.settings.unhealthy;
  const healthTone = runtime.health === "healthy" ? "available" : runtime.health === "error" ? "unavailable" : "neutral";
  const running = runtime.status === "running" && runtime.process_count > 0;
  return (
    <div className="usage-process-row">
      <div className="usage-process-identity">
        <div className="usage-process-name">
          <strong>{runtime.display_name}</strong>
          <span className={clsx("runtime-status-badge", healthTone)}>{healthLabel}</span>
        </div>
        <span className="usage-process-sub">{runtime.process_count ? `${runtime.process_count} ${t.settings.processes}` : t.settings.notRunning}</span>
      </div>
      {running && (
        <IconTooltip label={t.settings.stopDriverRuntime}>
          <button
            type="button"
            className="icon-button danger usage-stop-button"
            disabled={busy}
            aria-label={t.settings.stopDriverRuntime}
            onClick={() => void onStop(runtime.bundle_id)}
          >
            <Square size={14} />
          </button>
        </IconTooltip>
      )}
      <div className="runtime-driver-stat"><span>CPU</span><strong>{runtime.cpu_percent.toFixed(1)}%</strong></div>
      <div className="runtime-driver-stat"><span>{t.settings.memory}</span><strong>{formatBytes(runtime.memory_bytes)}</strong></div>
    </div>
  );
}

function ProcessUsageRow({ process, t }: { process: ProcessUsageInfo; t: I18nMessages }) {
  return (
    <div className="usage-process-row child">
      <div className="usage-process-identity">
        <div className="usage-process-name">
          <strong>{process.name}</strong>
        </div>
        <code className="usage-process-sub">{t.settings.processPid} {process.pid}</code>
      </div>
      <div className="runtime-driver-stat"><span>CPU</span><strong>{process.cpu_percent.toFixed(1)}%</strong></div>
      <div className="runtime-driver-stat"><span>{t.settings.memory}</span><strong>{formatBytes(process.memory_bytes)}</strong></div>
    </div>
  );
}

function StatusBadge({ available, label }: { available: boolean; label: string }) {
  return <span className={clsx("runtime-status-badge", available ? "available" : "unavailable")}>{label}</span>;
}

/** Native capability badges for one driver bundle. Unprobed drivers show a
 * single grey badge whose label is itself the call to action. Only the
 * undetected state carries a hint; probed badges stay plain because a
 * detected capability needs no explanation. */
function DriverCapabilities({ t, capabilities }: { t: I18nMessages; capabilities?: JdbcDriverCapabilities | null }) {
  if (!capabilities || (capabilities.read_only == null && capabilities.query_timeout == null)) {
    return (
      <IconTooltip label={t.settings.driverCapNotProbedHint}>
        <span className="driver-capability-badge undetected">
          <Sparkle size={12} />
          {t.settings.driverCapNotProbed}
        </span>
      </IconTooltip>
    );
  }
  return (
    <>
      {capabilities.read_only == null ? null : (
        <span className={clsx("driver-capability-badge", capabilities.read_only ? "supported" : "unsupported")}>
          {capabilities.read_only ? <Check size={12} /> : <X size={12} />}
          {t.settings.driverCapReadOnly}
        </span>
      )}
      {capabilities.query_timeout == null ? null : (
        <span className={clsx("driver-capability-badge", capabilities.query_timeout ? "supported" : "unsupported")}>
          {capabilities.query_timeout ? <Check size={12} /> : <X size={12} />}
          {t.settings.driverCapQueryTimeout}
        </span>
      )}
    </>
  );
}

function runtimeSourceLabel(t: I18nMessages, source: string) {
  if (source === "managed") return t.settings.runtimeSourceManaged;
  if (source === "embedded") return t.settings.runtimeSourceEmbedded;
  if (source === "external") return t.settings.runtimeSourceExternal;
  return t.settings.runtimeSourceUnavailable;
}

function storageItemLabel(t: I18nMessages, id: string) {
  if (id === "runtime") return t.settings.storageCategoryRuntime;
  if (id === "drivers") return t.settings.storageCategoryDrivers;
  if (id === "maven") return t.settings.storageCategoryMaven;
  if (id === "audit") return t.settings.storageCategoryAudit;
  if (id === "access") return t.settings.storageCategoryAccess;
  if (id === "config") return t.settings.storageCategoryConfig;
  if (id === "logs") return t.settings.storageCategoryLogs;
  if (id === "other") return t.settings.storageCategoryOther;
  return id;
}

function storageItemTone(id: string) {
  if (id === "runtime") return "runtime";
  if (id === "drivers") return "drivers";
  if (id === "maven") return "maven";
  if (id === "audit") return "audit";
  if (id === "access") return "access";
  if (id === "logs") return "logs";
  if (id === "other") return "other";
  return "config";
}

function formatBytes(bytes: number) {
  if (bytes === 0) return "0 KiB";
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KiB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MiB`;
}

function formatPercent(ratio: number) {
  const percent = Math.max(0, ratio * 100);
  return percent > 0 && percent < 0.1 ? "<0.1%" : `${percent.toFixed(1)}%`;
}

function AboutGlassBackdrop() {
  return (
    <div className="about-glass-backdrop" aria-hidden="true">
      <div className="about-aurora" />
      {/* The rear rim must be painted before the front glass samples it. */}
      <div className="about-glass-overlap">
        <span className="about-glass-face rear" />
        <span className="about-glass-rim rear"><span className="about-glass-reflection" /></span>
        <span className="about-glass-face front" />
        <span className="about-glass-rim front"><span className="about-glass-reflection" /></span>
      </div>
    </div>
  );
}

export function AboutUpdateSection({
  identity,
  t,
  enabled,
  state,
  autoCheckUpdates,
  onAutoCheckUpdatesChange,
  onCheck,
  onUpdate,
  onOpenProjectReleases,
  githubAcceleration,
  onGithubAccelerationChange,
  onOpenAccelerationProvider,
  onOpenChangelog,
  children
}: {
  identity: ReactNode;
  t: I18nMessages;
  enabled: boolean;
  state: UpdateState;
  autoCheckUpdates: boolean;
  onAutoCheckUpdatesChange: (checked: boolean) => void;
  onCheck: () => void;
  onUpdate: () => void;
  onOpenProjectReleases: () => void;
  githubAcceleration: boolean;
  onGithubAccelerationChange: (checked: boolean) => void;
  onOpenAccelerationProvider: () => void;
  /** Opens the site changelog at its top; the released version is the newest
   * card there, so no version anchor is needed. */
  onOpenChangelog: () => void;
  children?: ReactNode;
}) {
  const checking = state.kind === "checking";
  const canShowCheckAction = enabled && (checking || state.kind === "idle" || state.kind === "up-to-date"
    || (state.kind === "error" && state.phase === "check"));

  let icon: ReactNode = <RefreshCw size={19} />;
  let title = t.updates.readyTitle;
  let description = t.updates.readyDescription;

  if (!enabled || state.kind === "disabled") {
    icon = <Monitor size={19} />;
    title = t.updates.localBuildTitle;
    description = t.updates.localBuildDescription;
  } else if (checking) {
    title = t.updates.checkingTitle;
    description = t.updates.checkingDescription;
  } else if (state.kind === "up-to-date") {
    icon = <CheckCircle2 size={19} />;
    title = t.updates.upToDateTitle;
    description = formatMessage(t.updates.upToDateDescription, { version: APP_VERSION });
  } else if (state.kind === "available") {
    icon = <Download size={19} />;
    title = t.updates.availableTitle;
    description = formatMessage(t.updates.availableDescription, { version: state.version });
  } else if (state.kind === "downloading") {
    icon = <Download size={19} />;
    title = t.updates.downloadingTitle;
    description = state.total
      ? formatMessage(t.updates.downloadingProgress, {
          progress: Math.min(100, Math.round((state.downloaded / state.total) * 100))
        })
      : t.updates.downloadingDescription;
  } else if (state.kind === "relaunching") {
    icon = <RefreshCw size={19} />;
    title = t.updates.relaunchingTitle;
    description = t.updates.relaunchingDescription;
  } else if (state.kind === "error") {
    icon = <AlertTriangle size={19} />;
    if (state.phase === "download") {
      title = t.updates.downloadFailedTitle;
      description = t.updates.downloadFailedDescription;
    } else if (state.phase === "relaunch") {
      title = t.updates.relaunchFailedTitle;
      description = t.updates.relaunchFailedDescription;
    } else {
      title = t.updates.checkFailedTitle;
      description = t.updates.checkFailedDescription;
    }
  }

  const progress = state.kind === "downloading" && state.total
    ? Math.min(100, Math.round((state.downloaded / state.total) * 100))
    : null;

  const updateStrip = (
    <section
      className={clsx("about-update-section", "state-" + state.kind)}
      onPointerMove={(event) => {
        if (event.pointerType !== "mouse") return;
        const strip = event.currentTarget;
        const bounds = strip.getBoundingClientRect();
        strip.style.setProperty("--about-update-glow-position", `${event.clientX - bounds.left}px ${event.clientY - bounds.top - strip.clientTop}px`);
        strip.dataset.pointerGlow = "";
      }}
      onPointerLeave={(event) => { delete event.currentTarget.dataset.pointerGlow; }}
      onPointerCancel={(event) => { delete event.currentTarget.dataset.pointerGlow; }}
    >
      <div className="about-update-head">
        <div className="about-update-status">
          <div className={clsx("about-update-icon", (checking || state.kind === "relaunching") && "is-spinning")} aria-hidden="true">
            {icon}
          </div>
          <div className="about-update-content">
            <strong>{title}</strong>
            <p>{description}</p>
            {state.kind === "error"
              && (state.phase === "check" || state.phase === "download")
              && !githubAcceleration && (
                <p className="about-update-hint">{t.updates.accelerationHint}</p>
              )}
          </div>
        </div>
        <div className="about-update-actions">
          {state.kind === "downloading" && (
            <div
              className={clsx("update-progress", progress === null && "indeterminate")}
              role="progressbar"
              aria-label={t.updates.downloadingTitle}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={progress ?? undefined}
            >
              <span style={{ width: progress === null ? "22%" : String(progress) + "%" }} />
            </div>
          )}
          {(!enabled || state.kind === "disabled") && (
            <button type="button" className="button soft" onClick={onOpenProjectReleases}>
              <ExternalLink size={16} />
              {t.updates.openReleases}
            </button>
          )}
          {canShowCheckAction && (
            <button type="button" className="button soft" onClick={onCheck} disabled={checking}>
              <RefreshCw size={16} />
              {state.kind === "error" ? t.updates.retry : t.updates.checkNow}
            </button>
          )}
          {state.kind === "available" && (
            <>
              <button type="button" className="button soft" onClick={() => onOpenChangelog()}>
                <ScrollText size={16} />
                {t.updates.viewReleaseNotes}
              </button>
              <button type="button" className="button primary" onClick={onUpdate}>
                <Download size={16} />
                {t.updates.updateNow}
              </button>
            </>
          )}
          {state.kind === "error" && state.phase === "download" && (
            <>
              <button type="button" className="button soft" onClick={onOpenProjectReleases}>
                <ExternalLink size={16} />
                {t.updates.manualDownload}
              </button>
              <button type="button" className="button primary" onClick={onUpdate}>
                <Download size={16} />
                {t.updates.retry}
              </button>
            </>
          )}
          {state.kind === "error" && state.phase === "relaunch" && (
            <button type="button" className="button soft" onClick={onOpenProjectReleases}>
              <ExternalLink size={16} />
              {t.updates.openReleases}
            </button>
          )}
        </div>
      </div>
    </section>
  );

  return (
    <>
      <section className="panel about-hero-panel">
        <AboutGlassBackdrop />
        <div className="about-identity">
          <img src={brandLogoUrl} alt="" />
          {identity}
        </div>
        {updateStrip}
      </section>
      <div className="about-pref-grid">
        <div className="panel about-pref-tile">
          <span className="about-pref-label">{t.settings.autoCheckUpdates}</span>
          <Switch.Root
            className="switch"
            checked={enabled && autoCheckUpdates}
            disabled={!enabled}
            aria-label={t.settings.autoCheckUpdates}
            onCheckedChange={onAutoCheckUpdatesChange}
          >
            <Switch.Thumb className="switch-thumb" />
          </Switch.Root>
        </div>
        <div className="panel about-pref-tile about-pref-acceleration">
          <span className="about-pref-label">
            {t.settings.updateAcceleration}
            <IconTooltip label={t.settings.updateAccelerationTooltip}>
              <button type="button" className="switch-info" aria-label={t.settings.updateAccelerationTooltip}>
                <Info size={13} />
              </button>
            </IconTooltip>
          </span>
          <span className="about-update-acceleration-control">
            <button type="button" className="about-update-provider" onClick={onOpenAccelerationProvider}>
              {t.settings.updateAccelerationProvider}
              <SquareArrowUpRight size={12} />
            </button>
            <Switch.Root
              className="switch"
              checked={githubAcceleration}
              aria-label={t.settings.updateAcceleration}
              onCheckedChange={onGithubAccelerationChange}
            >
              <Switch.Thumb className="switch-thumb" />
            </Switch.Root>
          </span>
        </div>
        {children}
      </div>
    </>
  );
}
