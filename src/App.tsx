import * as Dialog from "@radix-ui/react-dialog";
import * as Tooltip from "@radix-ui/react-tooltip";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import clsx from "clsx";
import { AlertTriangle, Coffee, Copy, Database, Filter, Home, LifeBuoy, Logs, PenLine, Plus, RefreshCw, Settings, ShieldCheck, ShieldMinus, Trash2, Wrench, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { FormEvent, PointerEvent } from "react";
import brandLogoUrl from "../resources/logo.png";
import { detectLocale, formatList, formatMessage, messages, normalizeLocale, persistLocale } from "./i18n";
import type { Locale } from "./i18n";
import { api, WRONG_PASSWORD_ERROR } from "./lib/tauri";
import { useAppUpdater } from "./lib/updater";
import type { AppSnapshot, AuditEvent, ConnectionConfig, DatabaseType, ImportJdbcDriverInput, InstallJdbcDriverInput, JdbcCacheSelection, JdbcInstallProgress, JdbcRuntimeInstallProgress, JdbcStatus, JdbcStorageStatus, MainNavigationPayload, PolicyCheckResult, ServerConfig, SettingsConfig } from "./types";
import { WriteCenterView, type WriteDrafts } from "./features/write-center/WriteCenterView";
import { isWriteTool, WRITE_GROUP_TOOL, writeMessages, writeToolName, writeToolsEnabled } from "./write-i18n";
import { detectThemeMode, persistThemeMode, resolveTheme, systemTheme } from "./app/theme";
import { hasSeenBackgroundRunTip, markBackgroundRunTip } from "./app/tips";
import type { AuditFilters, EffectiveTheme, SettingsTab, ThemeMode, ToastMessage, ToastTone, View } from "./app/types";
import { usePopupGlint } from "./app/usePopupGlint";
import { buildAgentPrompt, compactConnectionError, enabledAccessTokens, formatConnectionTest, formatDiagnostics, newConnectionDraft, toolDisplayName, updateScrollFade, useScrollFade, viewTitle } from "./app/utils";
import { AuditMigrationDialog, AuditMigrationReminder, LanguageSwitcher, NavButton, SidebarFooter, SidebarUpdateReminder, WindowControls, WindowDragRegion } from "./components/chrome";
import { IconTooltip, ToastViewport } from "./components/ui";
import { OverviewView } from "./features/overview/OverviewView";
import { ConnectionDialog, ConnectionsView } from "./features/connections/ConnectionsView";
import { AccessControlView, PromptTokenDialog } from "./features/access/AccessControlView";
import { ToolsView } from "./features/tools/ToolsView";
import { AuditDetailDialog, AuditView } from "./features/audit/AuditView";
import { SettingsView } from "./features/settings/SettingsView";
import { EncryptionPasswordDialog } from "./features/settings/EncryptionPasswordDialog";
import { HelpView } from "./features/help/HelpView";
import { OnboardingWizard } from "./features/onboarding/OnboardingWizard";

type OnboardingState = "first-run" | "manual" | "leaving" | null;

type McpActivityTone = "success" | "error";
type McpToolCallCompletedPayload = { failed: boolean };
type JreUpdateAvailablePayload = { version: string };

// Let a start/stop transition settle before the tip covers the hero, so the
// status card does not change the moment the user clicks the toggle.
const BACKGROUND_TIP_DELAY_MS = 900;
const BACKGROUND_TIP_LEAVE_MS = 280;
const BACKGROUND_TIP_SUCCESS_MS = 1800;

// A scope names the controls that must be disabled while a request runs. Choose
// the scope that owns the buttons being acted on, not the command being called:
// unrelated views have to stay usable while an operation is in flight.
type BusyScope = "refresh" | "server" | "connections" | "access" | "tools" | "settings" | "jdbc" | "jreCheck" | "audit";

const MCP_ACTIVITY_DURATION_MS = 1750;
const MCP_ACTIVITY_REDUCED_DURATION_MS = 200;

function updateSidebarGlint(event: PointerEvent<HTMLElement>) {
  if (event.pointerType !== "mouse" || document.documentElement.dataset.systemMaterial !== "fallback") return;
  const { currentTarget: sidebar, clientX, clientY } = event;
  const bounds = sidebar.getBoundingClientRect();
  sidebar.style.setProperty("--sidebar-glint-position", `${clientX - bounds.left}px ${clientY - bounds.top}px`);
  sidebar.dataset.pointerGlow = "";
}

function hideSidebarGlint(event: PointerEvent<HTMLElement>) {
  delete event.currentTarget.dataset.pointerGlow;
}

function App({ firstRun }: { firstRun: boolean }) {
  const [onboarding, setOnboarding] = useState<OnboardingState>(firstRun ? "first-run" : null);
  const workspaceTitleRef = useRef<HTMLHeadingElement>(null);
  const isMacos = typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/i.test(navigator.userAgent);
  const [snapshot, setSnapshot] = useState<AppSnapshot | null>(null);
  const [activeView, setActiveView] = useState<View>("overview");
  const [writeDrafts, setWriteDrafts] = useState<WriteDrafts>({});
  const [writeConnectionId, setWriteConnectionId] = useState("");
  const [editing, setEditing] = useState<ConnectionConfig | null>(null);
  const [password, setPassword] = useState("");
  const [clearPassword, setClearPassword] = useState(false);
  const [revokeWriteOpen, setRevokeWriteOpen] = useState(false);
  // Counts in-flight requests per scope so overlapping ones keep that scope busy
  // until the last of them settles.
  const [busyScopes, setBusyScopes] = useState<ReadonlyMap<BusyScope, number>>(() => new Map());
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const [policySql, setPolicySql] = useState("SELECT * FROM users");
  const [policyKind, setPolicyKind] = useState<DatabaseType>("mysql");
  const [policyResult, setPolicyResult] = useState<PolicyCheckResult | null>(null);
  const [selectedAudit, setSelectedAudit] = useState<AuditEvent | null>(null);
  const [auditFilterOpen, setAuditFilterOpen] = useState(false);
  const [auditFilters, setAuditFilters] = useState<AuditFilters>({ from: "", to: "", tool: "", connection: "", status: "", token: "" });
  const [selectedTokenId, setSelectedTokenId] = useState("");
  const [createTokenRequest, setCreateTokenRequest] = useState(0);
  const [promptTokenDialogOpen, setPromptTokenDialogOpen] = useState(false);
  const [importRequest, setImportRequest] = useState<{ path: string; exportedAt: string | null } | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [showAuditClear, setShowAuditClear] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [jdbcStatus, setJdbcStatus] = useState<JdbcStatus | null>(null);
  const [jdbcStorageStatus, setJdbcStorageStatus] = useState<JdbcStorageStatus | null>(null);
  const [jdbcInstallProgress, setJdbcInstallProgress] = useState<JdbcInstallProgress | null>(null);
  const [jdbcRuntimeProgress, setJdbcRuntimeProgress] = useState<JdbcRuntimeInstallProgress | null>(null);
  const [locale, setLocale] = useState<Locale>(detectLocale);
  const [theme, setTheme] = useState<ThemeMode>(detectThemeMode);
  const [systemThemeMode, setSystemThemeMode] = useState<EffectiveTheme>(systemTheme);
  const [dismissedUpdateVersion, setDismissedUpdateVersion] = useState<string | null>(null);
  const [jreUpdateVersion, setJreUpdateVersion] = useState<string | null>(null);
  const [dismissedJreUpdateVersion, setDismissedJreUpdateVersion] = useState<string | null>(null);
  const [migrationDialogOpen, setMigrationDialogOpen] = useState(false);
  const [migrationRecoveryBusy, setMigrationRecoveryBusy] = useState(false);
  const [mcpActivitySequence, setMcpActivitySequence] = useState(0);
  const [mcpActivityTone, setMcpActivityTone] = useState<McpActivityTone>("success");
  const [backgroundTipVisible, setBackgroundTipVisible] = useState(false);
  const [backgroundTipLeaving, setBackgroundTipLeaving] = useState(false);
  const [backgroundTipSuccess, setBackgroundTipSuccess] = useState(false);
  const [windowVisible, setWindowVisible] = useState(() => document.visibilityState === "visible");
  const [confirmClearLegacy, setConfirmClearLegacy] = useState(false);
  const effectiveTheme = resolveTheme(theme, systemThemeMode);
  const t = messages[locale];
  const hasAuditFilters = Object.values(auditFilters).some(Boolean);
  const activeViewRef = useRef(activeView);
  const backgroundTipShownRef = useRef(false);
  const serverRunning = snapshot?.server_status.running ?? false;
  const autoStartStatus = snapshot?.auto_start_status;
  const mcpActivityEffectsEnabled = snapshot?.config.settings.mcp_activity_effects ?? true;
  const mcpActivityEffectsEnabledRef = useRef(mcpActivityEffectsEnabled);
  const mcpActivityPlayingRef = useRef(false);
  const mcpActivityTimerRef = useRef<number | undefined>(undefined);
  const stageScrollFadeRef = useScrollFade();
  usePopupGlint();

  useEffect(() => {
    activeViewRef.current = activeView;
    if (activeView !== "overview") {
      mcpActivityPlayingRef.current = false;
      window.clearTimeout(mcpActivityTimerRef.current);
      mcpActivityTimerRef.current = undefined;
      setMcpActivitySequence(0);
    }
  }, [activeView]);

  useEffect(() => {
    mcpActivityEffectsEnabledRef.current = mcpActivityEffectsEnabled;
    if (!mcpActivityEffectsEnabled) {
      mcpActivityPlayingRef.current = false;
      window.clearTimeout(mcpActivityTimerRef.current);
      mcpActivityTimerRef.current = undefined;
      setMcpActivitySequence(0);
    }
  }, [mcpActivityEffectsEnabled]);

  useEffect(() => {
    const handleVisibility = () => setWindowVisible(document.visibilityState === "visible");
    document.addEventListener("visibilitychange", handleVisibility);
    return () => document.removeEventListener("visibilitychange", handleVisibility);
  }, []);

  useEffect(() => {
    // Tell users once, when keeping the MCP service available becomes relevant:
    // the server is running on the Overview and launch-at-login is not set yet.
    // The window check matters on login launches, where the webview keeps
    // running while hidden in the tray.
    if (onboarding || activeView !== "overview" || !windowVisible) return;
    if (!serverRunning) return;
    if (autoStartStatus === "enabled" || autoStartStatus === "requires_approval") return;
    if (backgroundTipShownRef.current || hasSeenBackgroundRunTip()) return;
    const timer = window.setTimeout(() => {
      backgroundTipShownRef.current = true;
      markBackgroundRunTip("shown");
      setBackgroundTipSuccess(false);
      setBackgroundTipVisible(true);
    }, BACKGROUND_TIP_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [onboarding, serverRunning, autoStartStatus, activeView, windowVisible]);

  const updater = useAppUpdater(
    snapshot?.updater_enabled ?? null,
    snapshot?.config.settings.auto_check_updates ?? false
  );
  useEffect(() => {
    void refresh();
    void refreshJdbcStatus();
  }, []);

  useEffect(() => {
    if (snapshot?.config.settings.auto_check_updates !== true) return;

    const checkJreUpdateIfDue = () => {
      void api.checkJdbcRuntimeUpdateIfDue()
        .then((version) => {
          setJreUpdateVersion(version);
          if (version) void refreshJdbcStatus();
        })
        .catch(() => undefined);
    };

    checkJreUpdateIfDue();
    const handleVisibilityChange = () => {
      if (document.visibilityState === "visible") checkJreUpdateIfDue();
    };
    document.addEventListener("visibilitychange", handleVisibilityChange);
    return () => document.removeEventListener("visibilitychange", handleVisibilityChange);
  }, [snapshot?.config.settings.auto_check_updates]);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    void (async () => {
      try {
        unlisten = await listen<JdbcRuntimeInstallProgress>("jdbc://runtime-install-progress", (event) => {
          setJdbcRuntimeProgress(event.payload);
        });
        if (cancelled) {
          unlisten();
          unlisten = undefined;
        }
      } catch {
        // Preview mode and older runtimes may not provide event delivery.
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    void (async () => {
      try {
        unlisten = await listen<JdbcInstallProgress>("jdbc://driver-install-progress", (event) => {
          setJdbcInstallProgress(event.payload);
        });
        if (cancelled) {
          unlisten();
          unlisten = undefined;
        }
      } catch {
        // Preview mode and older runtimes may not provide event delivery.
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    void (async () => {
      try {
        unlisten = await listen<JreUpdateAvailablePayload>("jdbc://runtime-update-available", (event) => {
          setJreUpdateVersion(event.payload.version);
          void refreshJdbcStatus();
        });
        if (cancelled) {
          unlisten();
          unlisten = undefined;
        }
      } catch {
        // Event delivery is best-effort; the runtime settings can still check manually.
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [t]);

  useEffect(() => {
    if (activeView === "settings" && (settingsTab === "drivers" || settingsTab === "storage")) {
      void refreshJdbcStatus();
      if (settingsTab === "storage") void refreshJdbcStorageStatus();
    }
  }, [activeView, settingsTab]);

  useEffect(() => {
    if (hasAuditFilters) {
      setShowAuditClear(true);
      return;
    }
    if (!showAuditClear) return;
    const timer = window.setTimeout(() => setShowAuditClear(false), 240);
    return () => window.clearTimeout(timer);
  }, [hasAuditFilters, showAuditClear]);

  useEffect(() => {
    const preventContextMenu = (event: globalThis.MouseEvent) => event.preventDefault();
    document.addEventListener("contextmenu", preventContextMenu);
    return () => document.removeEventListener("contextmenu", preventContextMenu);
  }, []);

  useEffect(() => {
    const query = window.matchMedia("(prefers-color-scheme: dark)");
    const updateSystemTheme = () => {
      if (theme === "system") {
        setSystemThemeMode(query.matches ? "dark" : "light");
      }
    };

    updateSystemTheme();
    query.addEventListener("change", updateSystemTheme);
    return () => query.removeEventListener("change", updateSystemTheme);
  }, [theme]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.classList.toggle("dark", effectiveTheme === "dark");
    persistThemeMode(theme);
    void api.setWindowMaterialTheme(theme === "system" ? null : effectiveTheme === "dark")
      .then(([nativeDark, micaEnabled]) => {
        if (theme === "system") {
          setSystemThemeMode(nativeDark ? "dark" : "light");
        }
        document.documentElement.dataset.systemMaterial = micaEnabled ? "enabled" : "fallback";
      })
      .catch(() => {
        document.documentElement.dataset.systemMaterial = "fallback";
      });
  }, [theme, effectiveTheme]);

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  useEffect(() => {
    const configuredLanguage = snapshot?.config.settings.language;
    // An empty setting means the user has never chosen a language, so the
    // system-detected locale stays in effect.
    if (!configuredLanguage) return;
    const nextLocale = normalizeLocale(configuredLanguage);
    setLocale((current) => (current === nextLocale ? current : nextLocale));
    persistLocale(nextLocale);
  }, [snapshot?.config.settings.language]);

  useEffect(() => {
    void refresh({ quiet: true });
  }, [activeView]);

  const shownStartupError = useRef<string | null>(null);
  const jdbcStorageRefreshRef = useRef(false);
  useEffect(() => {
    const error = snapshot?.startup_error;
    if (!error || shownStartupError.current === error) return;
    shownStartupError.current = error;
    pushToast(error, "error");
  }, [snapshot?.startup_error]);

  // macOS convention: Cmd+? (Cmd+Shift+/) opens the documentation. The native
  // menu only carries the physical ⇧⌘/ combination — Tauri accelerators are key
  // codes and cannot express "?" — so the conventional "?" spelling is handled
  // here as well while the window has focus.
  useEffect(() => {
    if (!isMacos) return;
    function handleHelpShortcut(event: KeyboardEvent) {
      if (event.repeat || event.altKey || event.ctrlKey) return;
      if (!event.metaKey || !event.shiftKey) return;
      if (event.key !== "?" && event.code !== "Slash") return;
      event.preventDefault();
      void api.openProjectHelp().catch(showError);
    }
    window.addEventListener("keydown", handleHelpShortcut);
    return () => window.removeEventListener("keydown", handleHelpShortcut);
  }, [isMacos]);

  useEffect(() => {
    if (snapshot?.audit_migration.status === "ready") {
      setMigrationDialogOpen(false);
      setConfirmClearLegacy(false);
    }
  }, [snapshot?.audit_migration.status]);

  useEffect(() => {
    const timer = window.setInterval(() => {
      void refresh({ quiet: true });
    }, 15000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    let unlistenCompleted: UnlistenFn | undefined;
    let refreshTimer: number | undefined;
    let cancelled = false;

    const triggerActivity = (failed: boolean) => {
      if (!mcpActivityEffectsEnabledRef.current
        || activeViewRef.current !== "overview"
        || mcpActivityPlayingRef.current) return;

      mcpActivityPlayingRef.current = true;
      setMcpActivityTone(failed ? "error" : "success");
      setMcpActivitySequence((sequence) => sequence + 1);
      const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      const duration = reducedMotion ? MCP_ACTIVITY_REDUCED_DURATION_MS : MCP_ACTIVITY_DURATION_MS;
      window.clearTimeout(mcpActivityTimerRef.current);
      mcpActivityTimerRef.current = window.setTimeout(() => {
        mcpActivityPlayingRef.current = false;
        mcpActivityTimerRef.current = undefined;
      }, duration);
    };

    void (async () => {
      try {
        unlistenCompleted = await listen<McpToolCallCompletedPayload>("mcp://tool-call-completed", (event) => {
          triggerActivity(event.payload.failed);
          window.clearTimeout(refreshTimer);
          refreshTimer = window.setTimeout(() => void refresh({ quiet: true }), 120);
        });
        if (cancelled) {
          unlistenCompleted();
          unlistenCompleted = undefined;
        }
      } catch {
        // The low-frequency snapshot refresh remains available if event delivery is unavailable.
      }
    })();

    return () => {
      cancelled = true;
      unlistenCompleted?.();
      mcpActivityPlayingRef.current = false;
      window.clearTimeout(mcpActivityTimerRef.current);
      mcpActivityTimerRef.current = undefined;
      window.clearTimeout(refreshTimer);
    };
  }, []);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    let timer: number | undefined;
    void listen("write-approval-changed", () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void refresh({ quiet: true }), 120);
    }).then((dispose) => {
      if (cancelled) dispose();
      else unlisten = dispose;
    }).catch(() => {
      // The regular summary-only snapshot poll remains available.
    });
    return () => {
      cancelled = true;
      unlisten?.();
      window.clearTimeout(timer);
    };
  }, []);

  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;

    const applyNavigation = async (payload: MainNavigationPayload) => {
      if (cancelled) return;
      if (payload.view === "audit") {
        setAuditFilters({ from: "", to: "", tool: "", connection: "", status: "", token: "" });
        setActiveView("audit");
        try {
          const next = await api.snapshot();
          if (cancelled) return;
          applySnapshot(next);
          if (payload.audit_id) {
            const matched = next.audit_events.find((item) => item.id === payload.audit_id) ?? null;
            if (matched) setSelectedAudit(matched);
          }
        } catch {
          // Keep the user on the Audit view even if the refresh fails.
        }
        return;
      }
      if (payload.view === "access") {
        setActiveView("access");
        if (payload.token_id) setSelectedTokenId(payload.token_id);
        try {
          const next = await api.snapshot();
          if (cancelled) return;
          applySnapshot(next);
        } catch {
          // Keep the user on the Access Control view even if the refresh fails.
        }
      }
    };

    void listen<MainNavigationPayload>("main-navigate", (event) => {
      void api.takePendingNavigation().catch(() => null);
      void applyNavigation(event.payload);
    }).then((dispose) => {
      if (cancelled) dispose();
      else unlisten = dispose;
    }).catch(() => {
      // Ignore outside Tauri runtime.
    });

    void api.takePendingNavigation().then((pending) => {
      if (!cancelled && pending) {
        void applyNavigation(pending);
      }
    }).catch(() => {
      // Ignore outside Tauri runtime.
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  function beginBusy(scope: BusyScope) {
    setBusyScopes((current) => {
      const next = new Map(current);
      next.set(scope, (next.get(scope) ?? 0) + 1);
      return next;
    });
  }

  function endBusy(scope: BusyScope) {
    setBusyScopes((current) => {
      const count = current.get(scope) ?? 0;
      if (count === 0) return current;
      const next = new Map(current);
      if (count === 1) {
        next.delete(scope);
      } else {
        next.set(scope, count - 1);
      }
      return next;
    });
  }

  function isBusy(...scopes: BusyScope[]) {
    return scopes.some((scope) => (busyScopes.get(scope) ?? 0) > 0);
  }

  function applySnapshot(next: AppSnapshot) {
    setSnapshot((current) => current && current.version >= next.version ? current : next);
  }

  async function refresh(options: { quiet?: boolean } = {}) {
    if (!options.quiet) beginBusy("refresh");
    try {
      applySnapshot(await api.snapshot());
    } catch (error) {
      showError(error);
    } finally {
      if (!options.quiet) endBusy("refresh");
    }
  }

  function pushToast(message: string, tone: ToastTone = "success") {
    const id = crypto.randomUUID();
    setToasts((items) => [{ id, message, tone }, ...items].slice(0, 4));
    window.setTimeout(() => {
      dismissToast(id);
    }, tone === "error" ? 4200 : 2400);
  }

  function dismissToast(id: string) {
    setToasts((items) => items.map((item) => item.id === id ? { ...item, leaving: true } : item));
    window.setTimeout(() => {
      setToasts((items) => items.filter((item) => item.id !== id));
    }, 180);
  }

  function showError(error: unknown) {
    pushToast(error instanceof Error ? error.message : String(error), "error");
  }

  function openNewConnection() {
    setPassword("");
    setClearPassword(false);
    setEditing(newConnectionDraft(t.connections.newConnectionName));
  }

  function openExistingConnection(connection: ConnectionConfig) {
    setPassword("");
    setClearPassword(false);
    setEditing({ ...connection });
  }

  async function saveConnection(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!editing) return;
    beginBusy("connections");
    try {
      if (await api.previewConnectionWriteImpact({
        connection: editing,
        password: password.length > 0 ? password : null,
        clear_password: clearPassword
      })) {
        setRevokeWriteOpen(true);
        return;
      }
      await submitConnectionSave();
    } catch (error) {
      showError(error);
    } finally {
      endBusy("connections");
    }
  }

  async function confirmRevokeSave() {
    if (!revokeWriteOpen) return;
    beginBusy("connections");
    try {
      await submitConnectionSave();
    } catch (error) {
      showError(error);
    } finally {
      endBusy("connections");
    }
  }

  async function submitConnectionSave() {
    if (!editing) return;
    beginBusy("connections");
    try {
      const next = await api.upsertConnection({
        connection: editing,
        password: password.length > 0 ? password : null,
        clear_password: clearPassword
      });
      applySnapshot(next);
      setEditing(null);
      setRevokeWriteOpen(false);
      setPassword("");
      setClearPassword(false);
      pushToast(t.toast.connectionSaved);
    } catch (error) {
      showError(error);
    } finally {
      endBusy("connections");
    }
  }

  async function copyConnectionName(name: string) {
    try {
      await navigator.clipboard.writeText(name);
      pushToast(t.connections.nameCopied, "info");
    } catch (error) {
      showError(error);
    }
  }

  async function deleteConnection(id: string) {
    beginBusy("connections");
    try {
      applySnapshot(await api.deleteConnection(id));
      pushToast(t.toast.connectionDeleted);
    } catch (error) {
      showError(error);
    } finally {
      endBusy("connections");
    }
  }

  async function setConnectionEnabled(id: string, enabled: boolean) {
    beginBusy("connections");
    try {
      const connectionName = snapshot?.config.connections.find((connection) => connection.id === id)?.name ?? id;
      applySnapshot(await api.setConnectionEnabled(id, enabled));
      pushToast(
        formatMessage(enabled ? t.toast.connectionEnabled : t.toast.connectionDisabled, {
          connection: connectionName
        }),
        "info"
      );
    } catch (error) {
      showError(error);
    } finally {
      endBusy("connections");
    }
  }

  async function disableAllConnections() {
    const wasEmergencyDisconnected = Boolean(snapshot?.emergency_disconnect);
    beginBusy("connections");
    try {
      applySnapshot(await api.disableAllConnections());
      pushToast(
        wasEmergencyDisconnected
          ? t.toast.emergencyDisconnectRestored
          : t.toast.allConnectionsDisabled,
        "info"
      );
    } catch (error) {
      showError(error);
    } finally {
      endBusy("connections");
    }
  }

  async function clearAuditEvents() {
    beginBusy("audit");
    try {
      applySnapshot(await api.clearAuditEvents());
      setSelectedAudit(null);
      pushToast(t.toast.auditCleared, "info");
    } catch (error) {
      showError(error);
    } finally {
      endBusy("audit");
    }
  }

  async function testConnection(id: string) {
    if (!snapshot || snapshot.audit_migration.status !== "ready") return;
    beginBusy("connections");
    try {
      pushToast(formatConnectionTest(t, await api.testConnection(id)), "info");
      await refresh({ quiet: true });
    } catch (error) {
      pushToast(compactConnectionError(error), "error");
    } finally {
      endBusy("connections");
    }
  }

  async function testEditingConnection() {
    if (!editing || !snapshot || snapshot.audit_migration.status !== "ready") return;
    beginBusy("connections");
    try {
      pushToast(
        formatConnectionTest(t, await api.testConnectionInput({
          connection: editing,
          password: password.length > 0 ? password : null,
          clear_password: clearPassword
        })),
        "info"
      );
      await refresh({ quiet: true });
    } catch (error) {
      pushToast(compactConnectionError(error), "error");
    } finally {
      endBusy("connections");
    }
  }

  async function diagnoseConnection(id: string) {
    beginBusy("connections");
    try {
      pushToast(formatDiagnostics(t, await api.diagnoseConnection(id)), "info");
      await refresh({ quiet: true });
    } catch (error) {
      pushToast(compactConnectionError(error), "error");
    } finally {
      endBusy("connections");
    }
  }

  async function toggleServer() {
    if (!snapshot?.server_status.running && snapshot?.audit_migration.status !== "ready") return;
    beginBusy("server");
    try {
      applySnapshot(snapshot?.server_status.running ? await api.stopServer() : await api.startServer());
    } catch (error) {
      showError(error);
      await refresh({ quiet: true });
    } finally {
      endBusy("server");
    }
  }

  async function retryAuditMigration() {
    setMigrationRecoveryBusy(true);
    try {
      applySnapshot(await api.retryAuditMigration());
    } catch (error) {
      showError(error);
      await refresh({ quiet: true });
    } finally {
      setMigrationRecoveryBusy(false);
    }
  }

  async function clearLegacyAuditLog() {
    setMigrationRecoveryBusy(true);
    try {
      applySnapshot(await api.clearLegacyAuditLog());
    } catch (error) {
      showError(error);
      await refresh({ quiet: true });
    } finally {
      setMigrationRecoveryBusy(false);
      setConfirmClearLegacy(false);
    }
  }

  async function createAccessToken(name: string): Promise<boolean> {
    beginBusy("access");
    try {
      const result = await api.createAccessToken(name);
      setSelectedTokenId(result.token_id);
      await refresh({ quiet: true });
      try {
        await navigator.clipboard.writeText(result.secret);
        pushToast(t.access.tokenCreated);
      } catch (error) {
        showError(error);
      }
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("access");
    }
  }

  async function refreshJdbcStatus() {
    try {
      setJdbcStatus(await api.jdbcStatus());
    } catch (error) {
      showError(error);
    }
  }

  async function installJdbcRuntime(): Promise<boolean> {
    beginBusy("jdbc");
    setJdbcRuntimeProgress({ phase: "preparing", downloaded_bytes: 0, total_bytes: null, progress: 0 });
    try {
      await api.installJdbcRuntime();
      await refreshJdbcStatus();
      setJreUpdateVersion(null);
      pushToast(t.toast.jdbcRuntimeInstalled, "info");
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      setJdbcRuntimeProgress(null);
      endBusy("jdbc");
    }
  }

  async function removeJdbcRuntime(): Promise<boolean> {
    beginBusy("jdbc");
    try {
      await api.removeJdbcRuntime();
      await refreshJdbcStatus();
      await refreshJdbcStorageStatus();
      setJreUpdateVersion(null);
      pushToast(t.toast.jdbcRuntimeRemoved, "info");
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("jdbc");
    }
  }

  async function checkJdbcRuntimeUpdate(): Promise<string | null> {
    // A runtime update check only reads local metadata and fetches a remote
    // manifest, so it gets its own scope: it must not disable driver installs,
    // storage housekeeping or anything else.
    beginBusy("jreCheck");
    try {
      const version = await api.checkJdbcRuntimeUpdate();
      setJreUpdateVersion(version);
      if (version) {
        pushToast(formatMessage(t.toast.jdbcRuntimeUpdateAvailable, { version }), "info");
      } else if (jdbcStatus?.runtime.source === "managed") {
        pushToast(t.toast.jdbcRuntimeUpToDate, "info");
      }
      await refreshJdbcStatus();
      return version;
    } catch (error) {
      showError(error);
      return null;
    } finally {
      endBusy("jreCheck");
    }
  }

  async function checkAllUpdates() {
    await updater.checkForUpdates();
    await checkJdbcRuntimeUpdate();
  }

  async function refreshJdbcStorageStatus() {
    // A slow JDBC operation makes the backend slow to answer too. Skipping the
    // overlapping polls keeps them from queueing up behind it.
    if (jdbcStorageRefreshRef.current) return;
    jdbcStorageRefreshRef.current = true;
    try {
      setJdbcStorageStatus(await api.jdbcStorageStatus());
    } catch (error) {
      showError(error);
    } finally {
      jdbcStorageRefreshRef.current = false;
    }
  }

  async function clearJdbcCache(selection: JdbcCacheSelection): Promise<boolean> {
    beginBusy("jdbc");
    try {
      await api.clearJdbcCache(selection);
      await refreshJdbcStorageStatus();
      const clearedItems = formatList(locale, [
        selection.maven ? t.settings.clearMavenCacheOption : null,
        selection.old_runtimes ? t.settings.clearOldRuntimeOption : null,
        selection.debug_logs ? t.settings.clearDebugLogsOption : null
      ].filter((label): label is string => label !== null));
      pushToast(formatMessage(t.toast.cacheCleared, { items: clearedItems }), "info");
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("jdbc");
    }
  }

  async function stopJdbcDriverRuntime(bundleId: string): Promise<boolean> {
    beginBusy("jdbc");
    try {
      await api.stopJdbcDriverRuntime(bundleId);
      await refreshJdbcStorageStatus();
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("jdbc");
    }
  }

  async function installJdbcDriver(input: InstallJdbcDriverInput): Promise<boolean> {
    beginBusy("jdbc");
    setJdbcInstallProgress({ operation: "install", phase: "preparing", progress: 0 });
    try {
      await api.installJdbcDriver(input);
      setJdbcStatus(await api.jdbcStatus());
      pushToast(t.toast.jdbcDriverInstalled);
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("jdbc");
      setJdbcInstallProgress(null);
    }
  }

  async function importJdbcDriver(input: ImportJdbcDriverInput): Promise<boolean> {
    beginBusy("jdbc");
    setJdbcInstallProgress({ operation: "import", phase: "preparing", progress: 0 });
    try {
      await api.importJdbcDriver(input);
      setJdbcStatus(await api.jdbcStatus());
      pushToast(t.toast.jdbcDriverInstalled);
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("jdbc");
      setJdbcInstallProgress(null);
    }
  }

  async function deleteJdbcDriver(bundleId: string) {
    beginBusy("jdbc");
    try {
      setJdbcStatus(await api.deleteJdbcDriver(bundleId));
      pushToast(t.toast.jdbcDriverDeleted);
    } catch (error) {
      showError(error);
    } finally {
      endBusy("jdbc");
    }
  }

  async function updateAccess(action: () => Promise<AppSnapshot>, message: string): Promise<boolean> {
    beginBusy("access");
    try {
      applySnapshot(await action());
      pushToast(message, "info");
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("access");
    }
  }

  async function renameAccessToken(id: string, name: string) {
    return updateAccess(() => api.renameAccessToken(id, name), t.access.tokenRenamed);
  }

  async function rotateAccessToken(id: string): Promise<boolean> {
    beginBusy("access");
    try {
      const result = await api.rotateAccessToken(id);
      await refresh({ quiet: true });
      try {
        await navigator.clipboard.writeText(result.secret);
        pushToast(t.access.tokenRotated);
      } catch (error) {
        showError(error);
      }
      return true;
    } catch (error) {
      showError(error);
      return false;
    } finally {
      endBusy("access");
    }
  }

  async function deleteAccessToken(id: string) {
    return updateAccess(() => api.deleteAccessToken(id), t.access.tokenDeleted);
  }

  // Enabling authentication rewrites the server config, so the access view waits
  // for it too even though the save itself belongs to the settings scope.
  async function enableTokenAuthentication() {
    if (!snapshot) return;
    beginBusy("access");
    try {
      await saveServer({ ...snapshot.config.server, require_token: true });
    } finally {
      endBusy("access");
    }
  }
  async function copyPromptForToken(id: string) { try { const result = await api.getAccessTokenSecret(id); await navigator.clipboard.writeText(buildAgentPrompt(t, serverEndpoint, true, result.secret)); setPromptTokenDialogOpen(false); pushToast(t.toast.agentCopied, "info"); } catch (error) { showError(error); } }

  async function saveServer(server: ServerConfig): Promise<boolean> {
    beginBusy("settings");
    try {
      applySnapshot(await api.saveServerConfig(server));
      pushToast(t.toast.serverSaved, "info");
      return true;
    } catch (error) {
      showError(error);
      await refresh({ quiet: true });
      return false;
    } finally {
      endBusy("settings");
    }
  }

  async function changeLocale(next: Locale) {
    if (next === locale) return;
    // Switch the interface immediately, then persist; a failed save keeps the
    // local choice so the user is never stuck in an unreadable language.
    setLocale(next);
    persistLocale(next);
    const settings = snapshot?.config.settings;
    if (!settings) return;
    beginBusy("settings");
    try {
      const nextSnapshot = await api.saveSettingsConfig({ ...settings, language: next }, false);
      applySnapshot(nextSnapshot);
    } catch (error) {
      showError(error);
    } finally {
      endBusy("settings");
    }
  }

  async function saveSettings(settings: SettingsConfig, applyAutoStart = false) {
    beginBusy("settings");
    try {
      const nextLocale = normalizeLocale(settings.language);
      setLocale(nextLocale);
      persistLocale(nextLocale);
      const nextSnapshot = await api.saveSettingsConfig({ ...settings, language: nextLocale }, applyAutoStart);
      applySnapshot(nextSnapshot);
      if (applyAutoStart && settings.auto_start_mcp && nextSnapshot.auto_start_status === "requires_approval") {
        pushToast(messages[nextLocale].toast.autoStartRequiresApproval, "error");
      }
    } catch (error) {
      showError(error);
    } finally {
      endBusy("settings");
    }
  }

  function hideBackgroundTip() {
    setBackgroundTipLeaving(true);
    window.setTimeout(() => {
      setBackgroundTipVisible(false);
      setBackgroundTipLeaving(false);
      setBackgroundTipSuccess(false);
    }, BACKGROUND_TIP_LEAVE_MS);
  }

  function dismissBackgroundTip() {
    hideBackgroundTip();
  }

  async function enableAutoStartFromTip() {
    if (!snapshot || backgroundTipSuccess) return;
    setBackgroundTipSuccess(true);
    try {
      const nextSnapshot = await api.saveSettingsConfig({ ...snapshot.config.settings, auto_start_mcp: true }, true);
      applySnapshot(nextSnapshot);
      markBackgroundRunTip("enabled");
      if (nextSnapshot.auto_start_status === "requires_approval") {
        pushToast(messages[locale].toast.autoStartRequiresApproval, "error");
      }
      window.setTimeout(() => hideBackgroundTip(), BACKGROUND_TIP_SUCCESS_MS);
    } catch (error) {
      setBackgroundTipSuccess(false);
      showError(error);
    }
  }

  async function exportConnections(password: string | null) {
    // Pick the destination before taking the scope: the native save dialog stays
    // open until the user decides, and holding the scope across it would leave
    // every settings control disabled while they browse.
    let path: string | null;
    try {
      path = await api.pickConnectionExportPath(locale, password !== null);
    } catch (error) {
      showError(error);
      return;
    }
    if (!path) return;
    beginBusy("settings");
    try {
      const exportedCount = await api.exportConnections(path, password);
      pushToast(formatMessage(
        password === null ? t.toast.connectionsExported : t.toast.connectionsExportedEncrypted,
        { count: exportedCount }
      ), "info");
    } catch (error) {
      showError(error);
    } finally {
      endBusy("settings");
    }
  }

  async function applyConnectionsImport(path: string, password: string | null) {
    const result = await api.importConnections(path, password);
    applySnapshot(result.snapshot);
    pushToast(formatMessage(
      result.skipped_count > 0 ? t.toast.connectionsImportedPartial : t.toast.connectionsImported,
      { count: result.imported_count, skipped: result.skipped_count }
    ));
  }

  async function importConnections() {
    // Same ordering rationale as export: the picker runs before the scope is held.
    let path: string | null;
    try {
      path = await api.pickConnectionImportFile(locale);
    } catch (error) {
      showError(error);
      return;
    }
    if (!path) return;
    beginBusy("settings");
    try {
      const inspection = await api.inspectConnectionFile(path);
      if (!inspection.encrypted) {
        await applyConnectionsImport(path, null);
        return;
      }
      // Ask for the password before importing anything. The import command reads the file
      // again once the password is known.
      setImportError(null);
      setImportRequest({ path, exportedAt: inspection.exported_at });
    } catch (error) {
      showError(error);
    } finally {
      endBusy("settings");
    }
  }

  async function submitImportPassword(password: string) {
    if (!importRequest) return;
    beginBusy("settings");
    try {
      await applyConnectionsImport(importRequest.path, password);
      setImportRequest(null);
      setImportError(null);
    } catch (error) {
      // Keep the dialog open: retyping the password is the expected fix here.
      const message = error instanceof Error ? error.message : String(error);
      setImportError(message === WRONG_PASSWORD_ERROR ? t.connectionTransfer.wrongPassword : message);
    } finally {
      endBusy("settings");
    }
  }

  async function runPolicyCheck() {
    beginBusy("settings");
    try {
      setPolicyResult(await api.policyCheck(policyKind, policySql, 500));
    } catch (error) {
      showError(error);
    } finally {
      endBusy("settings");
    }
  }

  async function setToolEnabled(name: string, enabled: boolean, options?: { silent?: boolean }) {
    beginBusy("tools");
    try {
      applySnapshot(await api.setMcpToolEnabled(name, enabled));
      if (!options?.silent) {
        pushToast(
          formatMessage(enabled ? t.toast.toolEnabled : t.toast.toolDisabled, {
            // The three write tools move together, so the toast names the group
            // rather than whichever tool carried the click.
            tool: isWriteTool(name) ? writeMessages[locale].title : writeToolName(locale, name) ?? toolDisplayName(t, name)
          }),
          "info"
        );
      }
    } catch (error) {
      showError(error);
    } finally {
      endBusy("tools");
    }
  }

  async function finishOnboarding(completed: boolean) {
    if (onboarding === "first-run") await api.finishOnboarding();
    setOnboarding("leaving");
    if (completed) pushToast(t.onboarding.finished);
  }

  async function selectOnboardingJavaHome(path: string) {
    const current = await api.snapshot();
    applySnapshot(await api.saveSettingsConfig({ ...current.config.settings, jdbc_java_home: path }));
    await refreshJdbcStatus();
  }

  function copyAgentPrompt() {
    if (requireToken) {
      const activeTokens = enabledAccessTokens(snapshot?.access_tokens);
      if (activeTokens.length === 0) { setActiveView("access"); return; }
      if (activeTokens.length === 1) { void copyPromptForToken(activeTokens[0].id); return; }
      setPromptTokenDialogOpen(true); return;
    }
    const prompt = buildAgentPrompt(t, serverEndpoint, false);
    void navigator.clipboard
      .writeText(prompt)
      .then(() => pushToast(t.toast.agentCopied, "info"))
      .catch(showError);
  }

  const connections = snapshot?.config.connections ?? [];
  const enabledConnections = connections.filter((connection) => connection.enabled).length;
  const serverEndpoint = snapshot?.server_status.endpoint ?? "http://127.0.0.1:17321/mcp";
  const requireToken = snapshot?.config.server.require_token ?? true;
  const writeToolsOn = snapshot ? writeToolsEnabled(snapshot.tools) : false;
  const recentEvents = snapshot?.audit_events.slice(0, 8) ?? [];
  const availableUpdateVersion = updater.state.kind === "available" ? updater.state.version : null;
  const showUpdateReminder = availableUpdateVersion !== null && dismissedUpdateVersion !== availableUpdateVersion;
  const managedJreVersion = jdbcStatus?.runtime.managed_version ?? null;
  const showJreUpdateReminder = jreUpdateVersion !== null
    && dismissedJreUpdateVersion !== jreUpdateVersion
    && !snapshot?.config.settings.jdbc_java_home
    && managedJreVersion !== null
    && managedJreVersion !== jreUpdateVersion;
  const migrationReady = snapshot?.audit_migration.status === "ready";
  const emergencyDisconnect = Boolean(snapshot?.emergency_disconnect);

  return (
    <Tooltip.Provider delayDuration={180}>
      <div className="app-shell">
        <div className="ambient-grid" aria-hidden="true" />
        <WindowDragRegion />
        {!isMacos && <WindowControls t={t} />}

        {(!onboarding || onboarding === "leaving") && <>
        <div className={clsx("app-body", onboarding === "leaving" && "onboarding-reveal")}>
          <aside
            className="sidebar"
            onPointerEnter={updateSidebarGlint}
            onPointerMove={updateSidebarGlint}
            onPointerLeave={hideSidebarGlint}
            onPointerCancel={hideSidebarGlint}
          >
            <div className="brand">
              <div className="brand-mark"><img src={brandLogoUrl} alt="DataNexa" /></div>
              <div>
                <strong>DataNexa</strong>
                <span>MCP DATABASE GATEWAY</span>
              </div>
            </div>

            <nav className="nav-list">
              <NavButton icon={<Home />} label={t.nav.overview} active={activeView === "overview"} onClick={() => setActiveView("overview")} />
              <NavButton icon={<Database />} label={t.nav.connections} active={activeView === "connections"} onClick={() => setActiveView("connections")} />
              <NavButton icon={<Wrench />} label={t.nav.tools} active={activeView === "tools"} onClick={() => setActiveView("tools")} />
              <NavButton icon={<ShieldCheck />} label={t.access.title} active={activeView === "access"} onClick={() => setActiveView("access")} />
              <NavButton icon={<PenLine />} label={t.nav["write-center"]} active={activeView === "write-center"} onClick={() => setActiveView("write-center")} />
              <NavButton icon={<Logs />} label={t.nav.audit} active={activeView === "audit"} onClick={() => setActiveView("audit")} />
              <NavButton icon={<Settings />} label={t.nav.settings} active={activeView === "settings"} onClick={() => setActiveView("settings")} />
              <span className="nav-divider" aria-hidden="true" />
              <NavButton icon={<LifeBuoy />} label={t.nav.help} active={activeView === "help"} onClick={() => setActiveView("help")} />
            </nav>

            <div className="sidebar-bottom">
              {snapshot && snapshot.audit_migration.status !== "ready" ? (
                <AuditMigrationReminder t={t} state={snapshot.audit_migration} onOpen={() => setMigrationDialogOpen(true)} />
              ) : (
                <>
                  {showUpdateReminder && availableUpdateVersion && (
                    <SidebarUpdateReminder
                      t={t}
                      version={availableUpdateVersion}
                      onOpenAbout={() => {
                        setActiveView("settings");
                        setSettingsTab("about");
                      }}
                      onDismiss={() => setDismissedUpdateVersion(availableUpdateVersion)}
                    />
                  )}
                  {showJreUpdateReminder && jreUpdateVersion && (
                    <SidebarUpdateReminder
                      t={t}
                      version={jreUpdateVersion}
                      icon={<Coffee size={16} />}
                      title={t.updates.runtimeUpdateTitle}
                      compact={formatMessage(t.updates.runtimeUpdateCompact, { version: jreUpdateVersion })}
                      onOpenAbout={() => {
                        setActiveView("settings");
                        setSettingsTab("drivers");
                      }}
                      onDismiss={() => setDismissedJreUpdateVersion(jreUpdateVersion)}
                    />
                  )}
                </>
              )}
              <SidebarFooter
                t={t}
                running={Boolean(snapshot?.server_status.running)}
                startupFailed={Boolean(snapshot?.startup_error)}
                port={snapshot?.config.server.port ?? 17321}
                busy={isBusy("server")}
                disabled={!snapshot || (!snapshot.server_status.running && !migrationReady)}
                onToggle={toggleServer}
              />
            </div>
          </aside>

          <main className="workspace">
            {activeView === "settings" && snapshot && (
              <div className={clsx("about-bottom-aurora", settingsTab === "about" && "is-active")} aria-hidden="true" />
            )}
            <header className="topbar">
              <div className="page-title-block">
                <h1 ref={workspaceTitleRef} tabIndex={-1}>{viewTitle(t, activeView)}</h1>
                {activeView === "write-center" && <span className="page-title-badge">{writeMessages[locale].titleBadge}</span>}
              </div>
              <div className="top-actions">
                {snapshot && activeView === "audit" && (
                  <div className={clsx("top-filter-actions", hasAuditFilters && "active", !hasAuditFilters && showAuditClear && "leaving")}>
                    <IconTooltip label={t.audit.filter}>
                      <button type="button" className={clsx("icon-button", hasAuditFilters && "active-filter")} onClick={() => setAuditFilterOpen(true)} aria-label={t.audit.filter}>
                        <Filter size={17} />
                      </button>
                    </IconTooltip>
                    {showAuditClear && (
                      <span className={clsx("audit-clear-action", !hasAuditFilters && "leaving")}>
                        <IconTooltip label={t.audit.clearFilter}>
                          <button type="button" className="icon-button" onClick={() => setAuditFilters({ from: "", to: "", tool: "", connection: "", status: "", token: "" })} aria-label={t.audit.clearFilter}>
                            <X size={17} />
                          </button>
                        </IconTooltip>
                      </span>
                    )}
                  </div>
                )}
                {snapshot && activeView === "overview" && (
                  <div className="top-icon-actions">
                    <IconTooltip label={t.overview.copyAgentConfig}>
                      <button
                        type="button"
                        className="icon-button"
                        onClick={copyAgentPrompt}
                        aria-label={t.overview.copyAgentConfig}
                      >
                        <Copy size={17} />
                      </button>
                    </IconTooltip>
                  </div>
                )}
                {snapshot && activeView === "write-center" && (
                  <button
                    type="button"
                    role="switch"
                    aria-checked={writeToolsOn}
                    aria-label={writeMessages[locale].gateToggle}
                    className={clsx("write-top-switch", writeToolsOn && "on")}
                    disabled={isBusy("tools")}
                    // The switch itself shows the state; a toast would only
                    // cover the control it came from.
                    onClick={() => void setToolEnabled(WRITE_GROUP_TOOL, !writeToolsOn, { silent: true })}
                  >
                    <span className="write-top-switch-lever" aria-hidden="true"><i /></span>
                  </button>
                )}
                {activeView !== "help" && (
                  <div className={clsx("top-icon-actions", activeView === "connections" && emergencyDisconnect && "emergency-active")}>
                    {snapshot && activeView === "overview" && (
                      <LanguageSwitcher t={t} locale={locale} disabled={isBusy("settings")} onChange={(next) => void changeLocale(next)} />
                    )}
                    {snapshot && activeView === "connections" && (
                      <IconTooltip label={emergencyDisconnect ? t.connections.emergencyRestore : t.connections.emergencyDisable}>
                        <button
                          type="button"
                          className={clsx("icon-button danger", emergencyDisconnect && "emergency-toggle-active")}
                          onClick={disableAllConnections}
                          disabled={isBusy("connections") || (!snapshot.server_status.running && !emergencyDisconnect)}
                          aria-pressed={emergencyDisconnect}
                          aria-label={emergencyDisconnect ? t.connections.emergencyRestore : t.connections.emergencyDisable}
                        >
                          <AlertTriangle size={17} />
                        </button>
                      </IconTooltip>
                    )}
                    {snapshot && activeView === "audit" && (
                      <IconTooltip label={t.audit.clear}>
                        <button type="button" className="icon-button danger" onClick={clearAuditEvents} disabled={isBusy("audit") || snapshot.audit_events.length === 0} aria-label={t.audit.clear}>
                          <Trash2 size={17} />
                        </button>
                      </IconTooltip>
                    )}
                    <button type="button" className={clsx("icon-button", isBusy("refresh") && "is-spinning")} onClick={() => refresh()} disabled={isBusy("refresh")} aria-label={t.common.refresh}>
                      <RefreshCw size={17} />
                    </button>
                  </div>
                )}
                {snapshot && activeView === "connections" && (
                  <button type="button" className="button primary" onClick={openNewConnection} disabled={isBusy("connections") || emergencyDisconnect}>
                    <Plus size={16} />
                    {t.overview.newConnection}
                  </button>
                )}
                {snapshot && activeView === "access" && requireToken && (
                  <button type="button" className="button primary" onClick={() => setCreateTokenRequest((value) => value + 1)} disabled={isBusy("access")}><Plus size={16} />{t.access.create}</button>
                )}
              </div>
            </header>

            {activeView === "help" ? (
              <div className="view-stage view-help" key={activeView} ref={stageScrollFadeRef} onScroll={updateScrollFade}>
                <HelpView
                  t={t}
                  onOpenHelp={() => void api.openProjectHelp().catch(showError)}
                  onOpenIssues={() => void api.openProjectIssues().catch(showError)}
                />
              </div>
            ) : !snapshot ? (
              <div className="loading-panel">{t.overview.loading}</div>
            ) : (
              <div className={clsx("view-stage", `view-${activeView}`)} key={activeView} ref={stageScrollFadeRef} onScroll={updateScrollFade}>
                {activeView === "overview" && (
                  <OverviewView
                    t={t}
                    locale={locale}
                    snapshot={snapshot}
                    enabledConnections={enabledConnections}
                    recentEvents={recentEvents}
                    onAdd={openNewConnection}
                    onOpenConnections={() => setActiveView("connections")}
                    onOpenTools={() => setActiveView("tools")}
                    onOpenAudit={() => setActiveView("audit")}
                    onSelectAudit={setSelectedAudit}
                    onCopyAgentPrompt={copyAgentPrompt}
                    onToggleServer={toggleServer}
                    onToggleEmergency={disableAllConnections}
                    busy={isBusy("server")}
                    startDisabled={!snapshot.server_status.running && !migrationReady}
                    mcpActivitySequence={mcpActivitySequence}
                    mcpActivityTone={mcpActivityTone}
                    showBackgroundTip={backgroundTipVisible}
                    backgroundTipLeaving={backgroundTipLeaving}
                    backgroundTipSuccess={backgroundTipSuccess}
                    onEnableAutoStart={enableAutoStartFromTip}
                    onDismissBackgroundTip={dismissBackgroundTip}
                  />
                )}
                {activeView === "connections" && (
                  <ConnectionsView
                    t={t}
                    locale={locale}
                    onOpenWriteCenter={(id) => { setWriteConnectionId(id); setActiveView("write-center"); }}
                    connections={connections}
                    busy={isBusy("connections") || emergencyDisconnect}
                    onEdit={openExistingConnection}
                    onDelete={deleteConnection}
                    onTest={testConnection}
                    onDiagnose={diagnoseConnection}
                    onToggleEnabled={setConnectionEnabled}
                    migrationReady={migrationReady}
                    onCopyName={(name) => void copyConnectionName(name)}
                  />
                )}
                {activeView === "access" && <AccessControlView t={t} locale={locale} tokens={snapshot.access_tokens} connections={connections} tools={snapshot.tools} requireToken={requireToken} busy={isBusy("access")} selectedId={selectedTokenId} onSelectedIdChange={setSelectedTokenId} createRequest={createTokenRequest} onCreateRequestHandled={() => setCreateTokenRequest(0)} onEnableAuthentication={() => void enableTokenAuthentication()} onCreate={createAccessToken} onRename={renameAccessToken} onToggle={(id, enabled) => void updateAccess(() => api.setAccessTokenEnabled(id, enabled), enabled ? t.access.tokenEnabled : t.access.tokenDisabled)} onRotate={rotateAccessToken} onDelete={deleteAccessToken} onCopyPrompt={(id) => void copyPromptForToken(id)} onConnectionAllowed={(tokenId, connectionId, allowed) => void updateAccess(() => api.setTokenConnectionAllowed(tokenId, connectionId, allowed), t.access.permissionUpdated)} onToolAllowed={(tokenId, toolName, allowed) => void updateAccess(() => api.setTokenToolAllowed(tokenId, toolName, allowed), t.access.permissionUpdated)} onPluginPermissionError={showError} />}
                {activeView === "tools" && <ToolsView t={t} locale={locale} tools={snapshot.tools} busy={isBusy("tools")} onToggle={setToolEnabled} />}
                {activeView === "audit" && <AuditView t={t} locale={locale} events={snapshot.audit_events} tokens={snapshot.access_tokens} tools={snapshot.tools} connections={snapshot.config.connections} filters={auditFilters} onFiltersChange={setAuditFilters} filterOpen={auditFilterOpen} onFilterOpenChange={setAuditFilterOpen} onSelect={setSelectedAudit} />}
                {activeView === "write-center" && <WriteCenterView locale={locale} snapshot={snapshot} drafts={writeDrafts} onDraftsChange={setWriteDrafts} selectedId={writeConnectionId} onSelectedIdChange={setWriteConnectionId} onSnapshot={applySnapshot} onOpenAccess={() => setActiveView("access")} />}
                {activeView === "settings" && (
                  <SettingsView
                    t={t}
                    locale={locale}
                    theme={theme}
                    effectiveTheme={effectiveTheme}
                    server={snapshot.config.server}
                    settings={snapshot.config.settings}
                    autoStartStatus={snapshot.auto_start_status}
                    busy={isBusy("settings")}
                    jdbcBusy={isBusy("jdbc")}
                    jreCheckBusy={isBusy("jreCheck")}
                    tab={settingsTab}
                    auditEvents={snapshot.audit_events}
                    jdbcStatus={jdbcStatus}
                    jdbcStorageStatus={jdbcStorageStatus}
                    jdbcInstallProgress={jdbcInstallProgress}
                    jdbcRuntimeProgress={jdbcRuntimeProgress}
                    policySql={policySql}
                    policyKind={policyKind}
                    policyResult={policyResult}
                    updaterEnabled={snapshot.updater_enabled}
                    updateState={updater.state}
                    onCheckUpdate={() => void checkAllUpdates()}
                    onUpdate={() => void updater.installUpdate()}
                    onOpenProjectReleases={() => void api.openProjectReleases().catch(showError)}
                    onOpenGithubAccelerationProvider={() => void api.openGithubAccelerationProvider().catch(showError)}
                    onOpenAudit={() => setActiveView("audit")}
                    onTabChange={setSettingsTab}
                    onRefreshJdbcStatus={() => void refreshJdbcStatus()}
                    onInstallJdbcRuntime={installJdbcRuntime}
                    onRemoveJdbcRuntime={removeJdbcRuntime}
                    onCheckJdbcRuntimeUpdate={checkJdbcRuntimeUpdate}
                    onRefreshJdbcStorageStatus={() => void refreshJdbcStorageStatus()}
                    onClearJdbcCache={clearJdbcCache}
                    onStopJdbcDriverRuntime={stopJdbcDriverRuntime}
                    onOpenDataDirectory={() => void api.openDataDirectory().catch(showError)}
                    onOpenDebugLogFolder={() => void api.openDebugLogDirectory().catch(showError)}
                    onInstallJdbcDriver={installJdbcDriver}
                    onImportJdbcDriver={importJdbcDriver}
                    onDeleteJdbcDriver={(bundleId) => void deleteJdbcDriver(bundleId)}
                    onThemeChange={setTheme}
                    onPolicyKindChange={setPolicyKind}
                    onSqlChange={setPolicySql}
                    onPolicyCheck={runPolicyCheck}
                    onSaveServer={saveServer}
                    onSaveSettings={saveSettings}
                    onExportConnections={(password) => void exportConnections(password)}
                    onImportConnections={() => void importConnections()}
                    onOpenProjectHomepage={() => void api.openProjectHomepage().catch(showError)}
                    onOpenProjectSite={() => void api.openProjectSite().catch(showError)}
                    onOpenProjectChangelog={(version) => void api.openProjectChangelog(version).catch(showError)}
                    onReopenOnboarding={() => {
                      setActiveView("overview");
                      setOnboarding("manual");
                    }}
                  />
                )}
              </div>
            )}
          </main>
        </div>

        <ConnectionDialog
          t={t}
          editing={editing}
          busy={isBusy("connections")}
          password={password}
          clearPassword={clearPassword}
          onPasswordChange={setPassword}
          onClearPasswordChange={(checked) => {
            setClearPassword(checked);
            if (checked) setPassword("");
          }}
          onEditingChange={setEditing}
          onTest={testEditingConnection}
          migrationReady={migrationReady}
          jdbcDrivers={jdbcStatus?.drivers ?? []}
          onSubmit={saveConnection}
          onClose={() => setEditing(null)}
        />
        <Dialog.Root
          open={revokeWriteOpen}
          onOpenChange={(open) => {
            if (!open && !isBusy("connections")) setRevokeWriteOpen(false);
          }}
        >
          <Dialog.Portal>
            <Dialog.Overlay className="dialog-overlay revoke-write-overlay" />
            <Dialog.Content className="policy-dialog transfer-dialog revoke-write-dialog">
              <div className="dialog-titlebar">
                <div>
                  <Dialog.Title>{t.connectionDialog.revokeWriteTitle}</Dialog.Title>
                  <Dialog.Description>{t.connectionDialog.revokeWriteDescription}</Dialog.Description>
                </div>
                <Dialog.Close asChild>
                  <button type="button" className="icon-button" disabled={isBusy("connections")} aria-label={t.common.close}><X size={18} /></button>
                </Dialog.Close>
              </div>
              <div className="transfer-warning">
                <div className="transfer-warning-icon"><AlertTriangle size={22} /></div>
                <ul>
                  <li>{t.connectionDialog.revokeWriteTables}</li>
                  <li>{t.connectionDialog.revokeWriteGrants}</li>
                  <li>{t.connectionDialog.revokeWriteRestore}</li>
                </ul>
              </div>
              <footer className="transfer-dialog-actions">
                <Dialog.Close asChild>
                  <button type="button" className="button ghost" disabled={isBusy("connections")}>{t.common.cancel}</button>
                </Dialog.Close>
                <button type="button" className="button danger-solid" disabled={isBusy("connections")} onClick={() => void confirmRevokeSave()}>
                  <ShieldMinus size={16} />
                  {t.connectionDialog.revokeWriteConfirm}
                </button>
              </footer>
            </Dialog.Content>
          </Dialog.Portal>
        </Dialog.Root>
        <AuditDetailDialog t={t} locale={locale} event={selectedAudit ? snapshot?.audit_events.find((event) => event.id === selectedAudit.id) ?? null : null} onClose={() => setSelectedAudit(null)} />
        {importRequest ? (
          <EncryptionPasswordDialog
            t={t}
            mode="import"
            exportedAt={importRequest.exportedAt}
            error={importError}
            busy={isBusy("settings")}
            onSubmit={(password) => void submitImportPassword(password)}
            onCancel={() => {
              setImportRequest(null);
              setImportError(null);
            }}
          />
        ) : null}
        {snapshot && <PromptTokenDialog t={t} open={promptTokenDialogOpen} tokens={snapshot.access_tokens} connections={connections} tools={snapshot.tools} busy={isBusy("access")} onClose={() => setPromptTokenDialogOpen(false)} onSelect={(id) => void copyPromptForToken(id)} />}
        {snapshot && snapshot.audit_migration.status === "failed" && (
          <AuditMigrationDialog
            t={t}
            state={snapshot.audit_migration}
            open={migrationDialogOpen}
            busy={migrationRecoveryBusy}
            confirmClear={confirmClearLegacy}
            onOpenChange={setMigrationDialogOpen}
            onRetry={() => void retryAuditMigration()}
            onRequestClear={() => setConfirmClearLegacy(true)}
            onCancelClear={() => setConfirmClearLegacy(false)}
            onConfirmClear={() => void clearLegacyAuditLog()}
          />
        )}
        </>}
        {onboarding && (
          <OnboardingWizard
            t={t}
            locale={locale}
            languageBusy={isBusy("settings")}
            onLocaleChange={(next) => void changeLocale(next)}
            snapshot={snapshot}
            jdbcStatus={jdbcStatus}
            jdbcBusy={isBusy("jdbc")}
            driverProgress={jdbcInstallProgress}
            runtimeProgress={jdbcRuntimeProgress}
            leaving={onboarding === "leaving"}
            onSnapshot={applySnapshot}
            onRefreshJdbc={refreshJdbcStatus}
            onInstallRuntime={installJdbcRuntime}
            onSelectJavaHome={selectOnboardingJavaHome}
            onInstallDriver={installJdbcDriver}
            onImportDriver={importJdbcDriver}
            onFinish={finishOnboarding}
            onExited={() => {
              setOnboarding(null);
              workspaceTitleRef.current?.focus({ preventScroll: true });
            }}
          />
        )}
        <ToastViewport t={t} toasts={toasts} onDismiss={dismissToast} />
      </div>
    </Tooltip.Provider>
  );
}


export default App;
