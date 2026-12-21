import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Ban, ShieldAlert, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { detectThemeMode, resolveTheme, systemTheme } from "../../app/theme";
import { detectLocale, formatMessage, normalizeLocale, type Locale } from "../../i18n";
import { api } from "../../lib/tauri";

export interface SecurityAlertDto {
  revision: number;
  kind: "sql_blocked" | "circuit_breaker";
  language: string;
  actor_name?: string | null;
  connection_name?: string | null;
  sql?: string | null;
  count: number;
  window_minutes?: number | null;
  threshold?: number | null;
  audit_id?: string | null;
  token_id?: string | null;
  duration_ms: number;
}

const ALERT_COPY = {
  "zh-CN": {
    sqlTitle: "DataNexa 已阻止此 SQL",
    sqlFoot: "只读保护已拦截",
    viewLog: "查看日志",
    breakerTitle: "DataNexa 已自动熔断此令牌",
    pluginBreakerTitle: "DataNexa 已自动熔断此插件",
    breakerStatPrefix: "{minutes} 分钟内触发 ",
    breakerStatSuffix: " 次拦截",
    disabledBadge: "已停用",
    breakerFoot: "需在访问控制中手动恢复",
    logShort: "日志",
    goAccess: "前往访问控制",
    unknownAgent: "未鉴权请求",
    close: "关闭"
  },
  en: {
    sqlTitle: "DataNexa blocked this SQL",
    sqlFoot: "Blocked by read-only policy",
    viewLog: "View log",
    breakerTitle: "DataNexa tripped circuit breaker",
    pluginBreakerTitle: "DataNexa tripped plugin circuit breaker",
    breakerStatPrefix: "{minutes}m window · ",
    breakerStatSuffix: " denials",
    disabledBadge: "Disabled",
    breakerFoot: "Re-enable manually in Access Control",
    logShort: "Log",
    goAccess: "Access Control",
    unknownAgent: "Unauthenticated",
    close: "Close"
  }
} as const;

const BLOCKED_KEYWORD_RE =
  /^(\s*)(DELETE|DROP|UPDATE|INSERT|ALTER|TRUNCATE|CREATE|REPLACE|MERGE|GRANT|REVOKE|EXEC|EXECUTE|CALL|SET|LOCK|UNLOCK|ATTACH|DETACH|PRAGMA|COPY|LOAD)\b([\s\S]*)$/i;

function previewAlert(mode: "sql" | "breaker"): SecurityAlertDto {
  const language = detectLocale();
  if (mode === "breaker") {
    return {
      revision: 1,
      kind: "circuit_breaker",
      language,
      actor_name: "Claude Code",
      connection_name: null,
      sql: null,
      count: 5,
      window_minutes: 5,
      threshold: 5,
      audit_id: null,
      token_id: null,
      duration_ms: 8000
    };
  }
  return {
    revision: 1,
    kind: "sql_blocked",
    language,
    actor_name: "Claude Code",
    connection_name: "prod-mysql",
    sql: "DELETE FROM orders WHERE status = 'pending'",
    count: 1,
    window_minutes: null,
    threshold: null,
    audit_id: null,
    token_id: null,
    duration_ms: 5000
  };
}

function renderSqlPreview(sql: string) {
  const match = BLOCKED_KEYWORD_RE.exec(sql);
  if (!match) return <code>{sql}</code>;
  const [, leading, keyword, rest] = match;
  return (
    <code>
      {leading}
      <span className="kw">{keyword.toUpperCase()}</span>
      {rest}
    </code>
  );
}

export function SecurityAlertWindow({ previewMode }: { previewMode: "sql" | "breaker" | null }) {
  const [alert, setAlert] = useState<SecurityAlertDto | null>(() =>
    previewMode ? previewAlert(previewMode) : null
  );
  const [themeReady, setThemeReady] = useState(Boolean(previewMode));
  const [paused, setPaused] = useState(false);

  const closingRef = useRef(false);
  const readySentRef = useRef(false);
  const hoveredRef = useRef(false);
  const timerRef = useRef<number | null>(null);
  const remainingRef = useRef(5000);
  const startedAtRef = useRef(0);

  const locale: Locale = alert?.language ? normalizeLocale(alert.language) : detectLocale();
  const copy = ALERT_COPY[locale];

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const dismiss = useCallback(() => {
    clearTimer();
    if (previewMode) return;
    if (closingRef.current) return;
    closingRef.current = true;
    void invoke("close_security_alert").catch(() => {
      closingRef.current = false;
    });
  }, [clearTimer, previewMode]);

  const scheduleDismiss = useCallback(
    (delayMs: number) => {
      clearTimer();
      if (previewMode) return;
      remainingRef.current = Math.max(300, delayMs);
      if (hoveredRef.current) return;
      startedAtRef.current = Date.now();
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        dismiss();
      }, remainingRef.current);
    },
    [clearTimer, dismiss, previewMode]
  );

  // Sync theme and native Acrylic/Vibrancy material before revealing the window.
  useEffect(() => {
    if (previewMode) return;
    let cancelled = false;
    let sequence = 0;
    const query = window.matchMedia("(prefers-color-scheme: dark)");

    const applyTheme = async () => {
      const call = ++sequence;
      const mode = detectThemeMode();
      const dark = resolveTheme(mode, systemTheme()) === "dark";
      document.documentElement.classList.toggle("dark", dark);
      document.documentElement.dataset.theme = mode;
      try {
        const [nativeDark, material] = await api.setWindowMaterialTheme(mode === "system" ? null : dark);
        if (cancelled || call !== sequence) return;
        document.documentElement.dataset.systemMaterial = material ? "enabled" : "fallback";
        document.documentElement.classList.toggle("dark", material ? nativeDark : dark);
      } catch {
        if (cancelled || call !== sequence) return;
        document.documentElement.dataset.systemMaterial = "fallback";
      }
      setThemeReady(true);
    };

    const onStorage = (event: StorageEvent) => {
      if (event.key === "datanexa.theme") void applyTheme();
    };

    void applyTheme();
    query.addEventListener("change", applyTheme);
    window.addEventListener("storage", onStorage);
    return () => {
      cancelled = true;
      query.removeEventListener("change", applyTheme);
      window.removeEventListener("storage", onStorage);
    };
  }, [previewMode]);

  // Fetch initial alert and listen for updates (aggregation or breaker escalation).
  useEffect(() => {
    if (previewMode) return;
    let disposed = false;
    let unlisten: UnlistenFn | undefined;

    const loadInitial = async () => {
      try {
        const next = await invoke<SecurityAlertDto | null>("get_security_alert");
        if (disposed) return;
        if (!next) {
          dismiss();
          return;
        }
        setAlert(next);
      } catch {
        if (!disposed) dismiss();
      }
    };

    void listen<SecurityAlertDto>("security-alert-changed", (event) => {
      if (disposed || closingRef.current) return;
      setAlert(event.payload);
    })
      .then((dispose) => {
        if (disposed) {
          dispose();
          return;
        }
        unlisten = dispose;
        void loadInitial();
      })
      .catch(() => {
        if (!disposed) void loadInitial();
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [dismiss, previewMode]);

  // Reveal the native window once both theme material and alert data are ready.
  useEffect(() => {
    if (previewMode || !themeReady || !alert || readySentRef.current || closingRef.current) return;
    readySentRef.current = true;
    void invoke("ready_security_alert").catch(() => dismiss());
  }, [alert, dismiss, previewMode, themeReady]);

  // Restart countdown whenever a new revision arrives.
  const revision = alert?.revision;
  const durationMs = alert?.duration_ms ?? 5000;
  useEffect(() => {
    if (revision === undefined) return;
    scheduleDismiss(durationMs);
    return clearTimer;
  }, [clearTimer, durationMs, revision, scheduleDismiss]);

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const handleMouseEnter = () => {
    hoveredRef.current = true;
    setPaused(true);
    if (timerRef.current !== null) {
      clearTimer();
      const elapsed = Date.now() - startedAtRef.current;
      remainingRef.current = Math.max(400, remainingRef.current - elapsed);
    }
  };

  const handleMouseLeave = () => {
    hoveredRef.current = false;
    setPaused(false);
    if (!closingRef.current && alert) {
      scheduleDismiss(remainingRef.current);
    }
  };

  const openTarget = (target: "audit" | "access") => {
    clearTimer();
    if (previewMode) return;
    if (closingRef.current) return;
    closingRef.current = true;
    void invoke("open_security_alert_target", {
      target,
      auditId: alert?.audit_id ?? null,
      tokenId: alert?.token_id ?? null
    }).catch(() => {
      closingRef.current = false;
      dismiss();
    });
  };

  if (!alert) return null;

  const isBreaker = alert.kind === "circuit_breaker";
  const isPluginBreaker = isBreaker && Boolean(alert.token_id?.startsWith("plugin:"));
  const actorLabel = alert.actor_name?.trim() || copy.unknownAgent;

  return (
    <div
      className={`guard-toast${isBreaker ? " is-breaker" : ""}${paused ? " is-paused" : ""}`}
      style={{ ["--gt-duration" as string]: `${durationMs}ms` }}
      onMouseEnter={handleMouseEnter}
      onMouseLeave={handleMouseLeave}
    >
      <div className="gt-top">
        <div className={`gt-tile${isBreaker ? " is-solid" : ""}`} aria-hidden="true">
          {isBreaker ? <Ban size={17} strokeWidth={2.1} /> : <ShieldAlert size={17} strokeWidth={2} />}
        </div>
        <div className="gt-head-text">
          <div className="gt-title-row">
            <span className="gt-title">{isBreaker ? (isPluginBreaker ? copy.pluginBreakerTitle : copy.breakerTitle) : copy.sqlTitle}</span>
            {!isBreaker && alert.count > 1 && <span className="gt-count">×{alert.count}</span>}
          </div>
          <div className="gt-origin">
            <strong>{actorLabel}</strong>
            {!isBreaker && alert.connection_name ? ` · ${alert.connection_name}` : null}
          </div>
        </div>
        <button type="button" className="gt-close" aria-label={copy.close} onClick={dismiss}>
          <X size={14} strokeWidth={2} />
        </button>
      </div>

      {isBreaker ? (
        <div className="gt-breaker-box">
          <span className="gt-breaker-stat">
            {formatMessage(copy.breakerStatPrefix, { minutes: alert.window_minutes ?? 10 })}
            <strong>
              {alert.count} / {alert.threshold ?? alert.count}
            </strong>
            {copy.breakerStatSuffix}
          </span>
          <span className="gt-status-text">
            <span className="gt-status-dot" />
            {copy.disabledBadge}
          </span>
        </div>
      ) : (
        <div className="gt-code">{renderSqlPreview(alert.sql?.trim() || "SQL")}</div>
      )}

      <div className="gt-foot">
        <span className="gt-foot-note">{isBreaker ? copy.breakerFoot : copy.sqlFoot}</span>
        {isBreaker ? (
          <div className="gt-actions">
            <button type="button" className="gt-link secondary" onClick={() => openTarget("audit")}>
              {copy.logShort}
            </button>
            <button type="button" className="gt-link" onClick={() => openTarget("access")}>
              {copy.goAccess}
            </button>
          </div>
        ) : (
          <button type="button" className="gt-link" onClick={() => openTarget("audit")}>
            {copy.viewLog}
          </button>
        )}
      </div>

      <div className="gt-progress-track" aria-hidden="true">
        <div key={alert.revision} className="gt-progress-bar" />
      </div>
    </div>
  );
}
