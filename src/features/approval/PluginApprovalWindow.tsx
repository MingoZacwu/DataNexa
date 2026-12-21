import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Bot, Check, Database, List, Puzzle, Wrench, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type MouseEvent } from "react";
import pluginArt from "../../../resources/approval/approval-plugin.png";
import brandLogo from "../../../resources/logo.png";
import { detectThemeMode, resolveTheme, systemTheme } from "../../app/theme";
import { detectLocale, formatMessage } from "../../i18n";
import { api } from "../../lib/tauri";
import { writeMessages } from "../../write-i18n";

interface PluginApproval {
  authorization_id: string;
  agent_name: string;
  plugin_name: string;
  agent_version: string | null;
  plugin_version: string;
  expires_at: string;
}

export function PluginApprovalWindow() {
  const locale = detectLocale();
  const zh = locale === "zh-CN";
  const t = writeMessages[locale];
  const title = zh ? "插件访问授权" : "Plugin access authorization";
  const [approval, setApproval] = useState<PluginApproval | null>(null);
  const [ready, setReady] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [now, setNow] = useState(Date.now());
  const bound = useRef<string | null>(null);
  const pending = useRef(false);
  const closing = useRef(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const close = useCallback(() => {
    if (closing.current) return;
    closing.current = true;
    setReady(false);
    void getCurrentWindow().close().catch(() => setError(true));
  }, []);

  useEffect(() => {
    document.title = title;
    document.documentElement.lang = locale;
  }, [locale, title]);

  useEffect(() => {
    const clock = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(clock);
  }, []);

  useEffect(() => {
    let disposed = false;
    let revision = 0;
    const refresh = async () => {
      if (disposed || closing.current) return;
      const request = ++revision;
      try {
        const next = await invoke<PluginApproval | null>("get_plugin_approval");
        if (disposed || revision !== request) return;
        if (!next || (bound.current && bound.current !== next.authorization_id)) { close(); return; }
        bound.current = next.authorization_id;
        setNow(Date.now());
        setApproval(next);
      } catch {
        if (!disposed && revision === request) close();
      }
    };
    const subscription = listen("plugin-approval-changed", () => void refresh());
    void subscription.then(() => { if (!disposed) void refresh(); }, () => { if (!disposed) void refresh(); });
    const poll = window.setInterval(() => void refresh(), 2000);
    return () => {
      disposed = true;
      window.clearInterval(poll);
      void subscription.then((unlisten) => unlisten(), () => undefined);
    };
  }, [close]);

  const authorizationId = approval?.authorization_id;
  useEffect(() => {
    if (!authorizationId) return;
    let disposed = false;
    const show = async () => {
      const mode = detectThemeMode();
      const dark = resolveTheme(mode, systemTheme()) === "dark";
      const [nativeDark, material] = await api.setWindowMaterialTheme(mode === "system" ? null : dark)
        .catch(() => [dark, false] as const);
      if (disposed || closing.current) return;
      const root = document.documentElement;
      root.dataset.theme = mode;
      root.dataset.systemMaterial = material ? "enabled" : "fallback";
      root.classList.toggle("dark", material ? nativeDark : dark);
      await api.readyPluginApproval();
      if (disposed || closing.current) return;
      setReady(true);
      bodyRef.current?.focus();
    };
    void show().catch(() => { if (!disposed) close(); });
    return () => { disposed = true; };
  }, [authorizationId, close]);

  const expiresAt = approval ? Date.parse(approval.expires_at) : NaN;
  const seconds = Number.isFinite(expiresAt) ? Math.min(60, Math.max(0, Math.ceil((expiresAt - now) / 1000))) : 0;
  const decide = useCallback(async (allowed: boolean) => {
    if (pending.current || closing.current) return;
    if (allowed && (!ready || !authorizationId || !(Date.now() < expiresAt))) return;
    if (!authorizationId) { close(); return; }
    pending.current = true;
    setBusy(true);
    setError(false);
    try {
      await invoke("decide_plugin_approval", { authorizationId, allowed });
      close();
    } catch {
      if (!allowed || !(Date.now() < expiresAt)) close();
      else setError(true);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }, [authorizationId, close, expiresAt, ready]);

  useEffect(() => {
    if (authorizationId && seconds === 0 && !busy) void decide(false);
  }, [authorizationId, busy, decide, seconds]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); void decide(false); }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [decide]);

  function drag(event: MouseEvent<HTMLElement>) {
    if (event.button !== 0 || event.detail !== 1 || (event.target as Element).closest("button")) return;
    void invoke("drag_plugin_approval").catch(() => setError(true));
  }

  return <section className="write-approval-window is-plugin-approval" aria-labelledby="plugin-approval-heading">
    <aside className="wa-context" onMouseDown={drag}>
      <div className="wa-illustration plugin-approval-illustration" aria-hidden="true">
        <img src={pluginArt} alt="" draggable={false} />
      </div>
      <div className="wa-identity">
        <div className="wa-meta-label"><Puzzle size={13} aria-hidden="true" />{zh ? "插件" : "Plugin"}</div>
        <div className="wa-identity-name" title={approval?.plugin_name}>{approval?.plugin_name ?? "—"}</div>
        {approval && <div className="wa-meta plugin-approval-version" title={approval.plugin_version}>{zh ? "版本：" : "Version: "}{approval.plugin_version}</div>}
      </div>
      <div className="wa-brand"><img src={brandLogo} alt="" /><span>DataNexa</span></div>
    </aside>
    <div className="wa-main">
      <header className="wa-heading" onMouseDown={drag}>
        <h1 id="plugin-approval-heading">{title}</h1>
        <button className="wa-close" type="button" aria-label={t.closeReject} disabled={busy} onClick={() => void decide(false)}><X size={17} aria-hidden="true" /></button>
      </header>
      <div className="wa-body" ref={bodyRef} tabIndex={-1}>
        {!approval ? <p className="wa-meta" role="status">{t.loading}</p> : <>
          <p className="plugin-approval-request"><strong title={approval.plugin_name}>{approval.plugin_name}</strong> {zh ? "请求访问 DataNexa" : "is requesting access to DataNexa"}</p>
          <div className="plugin-approval-agent">
            <Bot size={14} aria-hidden="true" />
            <span>{zh ? "所属 Agent" : "Agent"}</span>
            <strong title={approval.agent_name}>{approval.agent_name}</strong>
            <span className="plugin-approval-source">{zh ? "由 Agent 提供，请仔细核实" : "Provided by the Agent. Please verify."}</span>
          </div>
          <div className="wa-reason plugin-approval-defaults">
            <div className="wa-reason-title">{zh ? "允许访问后，插件默认可以" : "By default, allowing access lets this plugin"}</div>
            <ul>
              <li><Database size={14} aria-hidden="true" />{zh ? "读取所有已启用的数据库连接" : "Read all enabled database connections"}</li>
              <li><Wrench size={14} aria-hidden="true" />{zh ? "使用已启用的受支持工具" : "Use enabled, supported tools"}</li>
              <li><List size={14} aria-hidden="true" />{zh ? "查看本插件的调用日志" : "View its own call logs"}</li>
            </ul>
          </div>
        </>}
        {error && <p className="wa-notice" role="alert">{zh ? "操作失败，请重试。" : "The action failed. Try again."}</p>}
      </div>
      <footer className="wa-footer">
        <p className="wa-meta plugin-approval-hint">{zh ? "可在「访问控制 → 插件授权」调整权限。" : "Manage permissions in Access Control → Plugin Authorizations."}</p>
        <div className="wa-actions">
          <button type="button" className="wa-button" disabled={busy} onClick={() => void decide(false)}><span>{t.reject}{approval && <time className={`wa-reject-timer${seconds <= 5 ? " is-urgent" : ""}`} dateTime={`PT${seconds}S`}>{formatMessage(t.rejectCountdown, { seconds })}</time>}</span></button>
          <button type="button" className="wa-button wa-primary" disabled={!ready || !approval || busy || seconds === 0} onClick={() => void decide(true)}><Check size={14} aria-hidden="true" />{zh ? "允许访问" : "Allow Access"}</button>
        </div>
      </footer>
    </div>
  </section>;
}
