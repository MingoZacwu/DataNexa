import * as Dialog from "@radix-ui/react-dialog";
import * as Switch from "@radix-ui/react-switch";
import clsx from "clsx";
import { Clipboard, Database, FileText, KeyRound, PenLine, Pencil, Plug, Power, RefreshCw, Trash2, Wrench, X } from "lucide-react";
import authRequiredArt from "../../../resources/states/auth-required.png";
import { pluginMessages, usePluginGrants } from "./plugin-grants";
import { useEffect, useRef, useState, type FormEvent } from "react";
import type { I18nMessages, Locale } from "../../i18n";
import { isWriteTool, WRITE_GROUP_TOOL, writeMessages, writeToolName } from "../../write-i18n";
import type { AccessTokenInfo, ConnectionConfig, McpToolInfo, PluginGrant } from "../../types";
import { DATABASE_LOGOS } from "../../app/assets";
import { enabledAccessTokens, toolDisplayName, toolIcon } from "../../app/utils";
import { IconTooltip, StatusPill } from "../../components/ui";
import { CapsuleDock } from "../../components/capsule-dock/CapsuleDock";
import { ListEmptyArt } from "../../components/EmptyStateArt";

type PermissionTab = "connections" | "tools";
type TokenDialogMode = "create" | "rename" | "rotate" | "delete" | null;
type PluginDialogSelection = { grant: PluginGrant; mode: "rename" | "delete" };

export function AccessControlView({
  t, locale, tokens, connections, tools, requireToken, busy, selectedId, onSelectedIdChange,
  createRequest, onCreateRequestHandled,
  onEnableAuthentication, onCreate, onRename, onToggle, onRotate, onDelete,
  onCopyPrompt, onConnectionAllowed, onToolAllowed, onPluginPermissionError
}: {
  t: I18nMessages;
  locale: Locale;
  tokens: AccessTokenInfo[];
  connections: ConnectionConfig[];
  tools: McpToolInfo[];
  requireToken: boolean;
  busy: boolean;
  createRequest: number;
  onCreateRequestHandled: () => void;
  selectedId: string;
  onSelectedIdChange: (id: string) => void;
  onEnableAuthentication: () => void;
  onCreate: (name: string) => Promise<boolean>;
  onRename: (id: string, name: string) => Promise<boolean>;
  onToggle: (id: string, enabled: boolean) => void;
  onRotate: (id: string) => Promise<boolean>;
  onDelete: (id: string) => Promise<boolean>;
  onCopyPrompt: (id: string) => void;
  onConnectionAllowed: (tokenId: string, connectionId: string, allowed: boolean) => void;
  onToolAllowed: (tokenId: string, toolName: string, allowed: boolean) => void;
  onPluginPermissionError: (message: string) => void;
}) {
  const [tab, setTab] = useState<PermissionTab>("connections");
  const [subject, setSubject] = useState<"tokens" | "plugins">("tokens");
  const [pluginId, setPluginId] = useState("");
  const [pluginDialog, setPluginDialog] = useState<PluginDialogSelection | null>(null);
  const plugins = usePluginGrants();
  const pt = pluginMessages(locale);
  const selectedPlugin = plugins.grants?.find((grant) => grant.id === pluginId) ?? plugins.grants?.[0];
  const [dialog, setDialog] = useState<TokenDialogMode>(null);
  const [name, setName] = useState("");
  const selected = tokens.find((token) => token.id === selectedId) ?? tokens[0];

  useEffect(() => {
    if (selectedId.startsWith("plugin:")) {
      setSubject("plugins");
      setPluginId(selectedId);
      void plugins.refresh();
      return;
    }
    if (selected && selected.id !== selectedId) onSelectedIdChange(selected.id);
  }, [selected, selectedId, onSelectedIdChange, plugins.refresh]);

  useEffect(() => {
    if (createRequest > 0) {
      setSubject("tokens");
      setName("");
      setDialog("create");
      onCreateRequestHandled();
    }
  }, [createRequest, onCreateRequestHandled]);

  const openPluginDialog = (grant: PluginGrant, mode: PluginDialogSelection["mode"]) => {
    setPluginId(grant.id);
    setPluginDialog({ grant, mode });
  };

  const submitName = async (event: FormEvent) => {
    event.preventDefault();
    const succeeded = dialog === "create"
      ? await onCreate(name)
      : Boolean(selected && await onRename(selected.id, name));
    if (succeeded) setDialog(null);
  };

  const tokenAuthOff = subject === "tokens" && !requireToken;
  const inspectorSubjectRef = useRef<"tokens" | "plugins">(subject);
  if (!tokenAuthOff) inspectorSubjectRef.current = subject;
  const inspectorSubject = tokenAuthOff ? inspectorSubjectRef.current : subject;

  return (
    <>
      <section className={clsx("access-workbench capsule-dock-host", tokenAuthOff && "single-panel")}>
        <AccessPanel kind="subjects" t={t} locale={locale} index={subject === "tokens" ? 0 : 1} onChange={(index) => {
          setSubject(index === 0 ? "tokens" : "plugins");
          if (index === 1) void plugins.refresh();
        }}>
          {subject === "tokens"
            ? <AccessHeading label={t.access.mcpTokens} count={String(tokens.length)} />
            : <AccessHeading label={pt.title} count={plugins.grants ? String(plugins.grants.length) : "—"} />}
          <div className="access-token-list page-scroll-list" hidden={subject !== "tokens"}>
            {!requireToken ? (
              <section className="access-prerequisite">
                <img className="access-prerequisite-art" src={authRequiredArt} alt="" draggable={false} />
                <h2>{t.access.authenticationRequired}</h2>
                <p>{t.access.authenticationRequiredText}</p>
                <button type="button" className="button primary" onClick={onEnableAuthentication} disabled={busy}><KeyRound size={16} />{t.access.enableAuthentication}</button>
              </section>
            ) : tokens.length === 0 ? <ListEmptyArt label={t.access.emptyList} /> : (
              <div className="access-token-rows">
                {tokens.map((token) => (
                  <div className={clsx("access-token-row", token.id === selected?.id && "selected", !token.enabled && "disabled")} key={token.id}>
                    <button type="button" className="access-token-select" onClick={() => onSelectedIdChange(token.id)}>
                      <span className="token-glyph"><KeyRound size={17} /></span>
                      <span className="access-token-copy"><span><strong>{token.name}</strong><StatusPill tone={token.enabled ? "green" : "slate"} label={token.enabled ? t.access.enabled : t.access.disabled} /></span><code>{shortId(token.id)} · {token.last_used_at ? new Date(token.last_used_at).toLocaleString() : t.access.neverUsed}</code></span>
                    </button>
                    <div className="row-actions">
                      <IconTooltip label={token.enabled ? t.access.disable : t.access.enable}><button type="button" className={clsx("icon-button connection-toggle-button", !token.enabled && "off")} onClick={() => onToggle(token.id, !token.enabled)} disabled={busy}><Power size={16} /></button></IconTooltip>
                      <IconTooltip label={t.access.rename}><button type="button" className="icon-button" onClick={() => { onSelectedIdChange(token.id); setName(token.name); setDialog("rename"); }} disabled={busy}><Pencil size={16} /></button></IconTooltip>
                      <IconTooltip label={t.access.rotate}><button type="button" className="icon-button" onClick={() => { onSelectedIdChange(token.id); setDialog("rotate"); }} disabled={busy}><RefreshCw size={16} /></button></IconTooltip>
                      <IconTooltip label={t.access.delete}><button type="button" className="icon-button danger" onClick={() => { onSelectedIdChange(token.id); setDialog("delete"); }} disabled={busy}><Trash2 size={16} /></button></IconTooltip>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
          <div className="access-token-list page-scroll-list" hidden={subject !== "plugins"}>
            {!plugins.grants && (plugins.loadFailed
              ? <div className="empty-state" role="alert">{pt.loadFailed} <button type="button" className="button ghost" onClick={() => void plugins.refresh()}>{pt.retry}</button></div>
              : <div className="empty-state" role="status">{pt.loading}</div>)}
            {plugins.grants?.length === 0 && <ListEmptyArt label={pt.empty} />}
            {plugins.grants?.map((grant) => (
              <div className={clsx("access-token-row access-plugin-row", grant.id === selectedPlugin?.id && "selected", grant.status !== "active" && "disabled")} key={grant.id}>
                <button type="button" className="access-token-select" onClick={() => setPluginId(grant.id)}>
                  <span className="token-glyph"><Plug size={17} /></span>
                  <span className="access-token-copy">
                    <span><strong>{grant.plugin_name}</strong><StatusPill tone={grant.status === "active" ? "green" : "slate"} label={pt[grant.status]} /></span>
                    <span className="access-plugin-list-agent">{grant.agent_name}</span>
                  </span>
                </button>
                {grant.status !== "awaiting_activation" && <div className="row-actions">
                  {(grant.status === "active" || grant.status === "paused") && (
                    <IconTooltip label={grant.status === "active" ? t.access.disable : t.access.enable}><button type="button" className={clsx("icon-button connection-toggle-button", grant.status !== "active" && "off")} onClick={() => { void plugins.update(grant.id, { action: "set_enabled", enabled: grant.status !== "active" }).then((ok) => { if (!ok) onPluginPermissionError(pt.failed); }); }} disabled={plugins.busy} aria-label={grant.status === "active" ? t.access.disable : t.access.enable}><Power size={16} /></button></IconTooltip>
                  )}
                  <IconTooltip label={pt.rename}><button type="button" className="icon-button" onClick={() => openPluginDialog(grant, "rename")} disabled={plugins.busy} aria-label={pt.rename}><Pencil size={16} /></button></IconTooltip>
                  <IconTooltip label={pt.delete}><button type="button" className="icon-button danger" onClick={() => openPluginDialog(grant, "delete")} disabled={plugins.busy} aria-label={pt.delete}><Trash2 size={16} /></button></IconTooltip>
                </div>}
              </div>
            ))}
          </div>
        </AccessPanel>

        <AccessPanel kind="permissions" t={t} locale={locale} collapsed={tokenAuthOff} index={tab === "connections" ? 0 : 1} onChange={(index) => setTab(index === 0 ? "connections" : "tools")}>
          {inspectorSubject === "plugins" ? (selectedPlugin ? <PluginInspector key={selectedPlugin.id} tab={tab} grant={selectedPlugin} t={t} locale={locale} connections={connections} tools={tools} plugins={plugins} onPermissionError={onPluginPermissionError} /> : <div className="empty-state access-empty-inspector">{plugins.grants ? pt.emptyHelp : plugins.loadFailed ? pt.loadFailed : pt.loading}</div>) : selected ? (
            <>
              <div className="access-inspector-heading">
                <div className="access-token-identity"><span className="token-glyph large"><KeyRound size={20} /></span><div><span><strong>{selected.name}</strong><StatusPill tone={selected.enabled ? "green" : "slate"} label={selected.enabled ? t.access.enabled : t.access.disabled} /></span><code>{shortId(selected.id)}</code></div></div>
                <div className="access-primary-actions">
                  <IconTooltip label={t.access.copyPrompt}><button type="button" className="icon-button" onClick={() => onCopyPrompt(selected.id)} disabled={busy || !selected.enabled} aria-label={t.access.copyPrompt}><Clipboard size={16} /></button></IconTooltip>
                </div>
              </div>

              <dl className="access-token-meta">
                <div><dt>{t.access.createdAt}</dt><dd>{new Date(selected.created_at).toLocaleString()}</dd></div>
                <div><dt>{t.access.lastUsed}</dt><dd>{selected.last_used_at ? new Date(selected.last_used_at).toLocaleString() : t.access.neverUsed}</dd></div>
              </dl>

              <div className="access-permission-pages">
                {tab === "connections"
                  ? <AccessHeading label={t.access.databasePermissions} count={`${allowedConnections(selected, connections)} / ${connections.filter((item) => item.enabled).length}`} />
                  : <AccessHeading label={t.access.toolPermissions} count={`${allowedTools(selected, tools)} / ${tools.filter((item) => item.enabled).length}`} />}
                <div className="access-permission-list page-scroll-list" hidden={tab !== "connections"}>{connections.map((connection) => {
                  const allowed = connection.enabled && !selected.denied_connections.includes(connection.id);
                  return <PermissionRow key={connection.id} icon={<img src={DATABASE_LOGOS[connection.type]} alt="" />} iconClassName="permission-icon" title={connection.name} detail={connection.enabled ? connection.database : t.access.globallyDisabled} checked={allowed} disabled={busy || !connection.enabled} globallyDisabled={!connection.enabled} label={t.access.allowConnection} onChange={(checked) => onConnectionAllowed(selected.id, connection.id, checked)} />;
                })}</div>
                <div className="access-permission-list page-scroll-list" hidden={tab !== "tools"}>
                  {tools.filter((tool) => !isWriteTool(tool.name)).map((tool) => {
                    const allowed = tool.enabled && !selected.denied_tools.includes(tool.name);
                    const ToolIcon = toolIcon(tool.name);
                    return <PermissionRow key={tool.name} icon={<ToolIcon size={16} />} iconClassName="tool-icon" title={writeToolName(locale, tool.name) ?? toolDisplayName(t, tool.name)} detail={tool.enabled ? tool.name : t.access.globallyDisabled} checked={allowed} disabled={busy || !tool.enabled} globallyDisabled={!tool.enabled} label={t.access.allowTool} onChange={(checked) => onToolAllowed(selected.id, tool.name, checked)} />;
                  })}
                  <WriteToolGroup t={t} locale={locale} tools={tools.filter((tool) => isWriteTool(tool.name))} token={selected} busy={busy} onChange={(checked) => onToolAllowed(selected.id, WRITE_GROUP_TOOL, checked)} />
                </div>
              </div>
            </>
          ) : <div className="empty-state access-empty-inspector">{t.access.empty}</div>}
        </AccessPanel>
      </section>

      {pluginDialog && <PluginGrantDialog
        selection={pluginDialog} t={t} locale={locale} busy={plugins.busy}
        onClose={() => setPluginDialog(null)} onUpdate={plugins.update}
      />}
      <TokenDialog t={t} mode={dialog} name={name} busy={busy} onNameChange={setName} onClose={() => setDialog(null)} onSubmit={submitName} onConfirm={async () => {
        if (!selected) return;
        const succeeded = dialog === "rotate"
          ? await onRotate(selected.id)
          : dialog === "delete" && await onDelete(selected.id);
        if (succeeded) setDialog(null);
      }} />
    </>
  );
}

function AccessPanel({ kind, t, locale, collapsed = false, index, onChange, children }: {
  kind: "subjects" | "permissions";
  t: I18nMessages;
  locale: Locale;
  collapsed?: boolean;
  index: number;
  onChange: (index: number) => void;
  children: React.ReactNode;
}) {
  const subjects = kind === "subjects";
  const Panel = subjects ? "div" : "aside";
  const panelId = `access-${kind}`;
  return (
    <Panel className={clsx("panel", subjects ? "access-browser" : "access-inspector")} aria-hidden={collapsed || undefined}>
      <div className="access-tab-panel" id={panelId} role="tabpanel" aria-labelledby={`${panelId}-tab-${index}`}>
        {children}
      </div>
      <CapsuleDock panelId={panelId} label={subjects ? t.access.subjects : t.access.permissions} hidden={collapsed} index={index} onChange={onChange}
        scrollSelector=".page-scroll-list:not([hidden])"
        tabs={subjects ? [
          { icon: KeyRound, label: t.access.tokenTab, title: t.access.mcpTokens },
          { icon: Plug, label: t.access.pluginTab, title: pluginMessages(locale).title }
        ] : [
          { icon: Database, label: t.connectionDialog.database, title: t.access.databasePermissions },
          { icon: Wrench, label: t.nav.tools, title: t.access.toolPermissions }
        ]} />
    </Panel>
  );
}

function PluginInspector({ tab, grant, t, locale, connections, tools, plugins, onPermissionError }: { tab: PermissionTab; grant: PluginGrant; t: I18nMessages; locale: Locale; connections: ConnectionConfig[]; tools: McpToolInfo[]; plugins: ReturnType<typeof usePluginGrants>; onPermissionError: (message: string) => void }) {
  const pt = pluginMessages(locale);
  const disabled = plugins.busy || grant.status !== "active";
  const activeConnections = connections.filter((item) => item.enabled);
  const activeTools = tools.filter((item) => item.enabled);
  const allowTool = (tool: McpToolInfo) => !grant.denied_tools.includes(tool.name) && (!isWriteTool(tool.name) || !grant.denied_tools.includes(WRITE_GROUP_TOOL));
  const updatePermission = async (update: Parameters<typeof plugins.update>[1]) => {
    if (!await plugins.update(grant.id, update)) onPermissionError(pt.failed);
  };
  return <>
    <div className="access-inspector-heading access-plugin-heading">
      <div className="access-token-identity">
        <span className="token-glyph large"><Plug size={20} /></span>
        <div><span><strong>{grant.plugin_name}</strong><StatusPill tone={grant.status === "active" ? "green" : "slate"} label={pt[grant.status]} /></span></div>
      </div>
    </div>
    <dl className="access-token-meta">
      <div><dt>{pt.version}</dt><dd title={grant.plugin_version}>{grant.plugin_version}</dd></div>
      <div><dt>{pt.expires}</dt><dd>{new Date(grant.expires_at).toLocaleString(locale)}</dd></div>
      <div className="access-plugin-agent">
        <dt>{pt.agent}</dt>
        <dd>{grant.agent_name}{grant.agent_version && ` · ${grant.agent_version}`}</dd>
      </div>
    </dl>
    <div className="access-permission-pages">
      {tab === "connections"
        ? <AccessHeading label={t.access.databasePermissions} count={`${activeConnections.filter((item) => !grant.denied_connections.includes(item.id)).length} / ${activeConnections.length}`} />
        : <AccessHeading label={t.access.toolPermissions} count={`${activeTools.filter(allowTool).length} / ${activeTools.length}`} />}
      <div className="access-permission-list page-scroll-list" hidden={tab !== "connections"}>{connections.map((connection) => <PermissionRow key={connection.id} icon={<img src={DATABASE_LOGOS[connection.type]} alt="" />} iconClassName="permission-icon" title={connection.name} detail={connection.enabled ? connection.database : t.access.globallyDisabled} checked={connection.enabled && !grant.denied_connections.includes(connection.id)} disabled={disabled || !connection.enabled} globallyDisabled={!connection.enabled} label={t.access.allowConnection} onChange={(allowed) => void updatePermission({ action: "set_connection", connection_id: connection.id, allowed })} />)}</div>
      <div className="access-permission-list page-scroll-list" hidden={tab !== "tools"}>
        {tools.filter((tool) => !isWriteTool(tool.name)).map((tool) => {
          const ToolIcon = toolIcon(tool.name);
          return <PermissionRow key={tool.name} icon={<ToolIcon size={16} />} iconClassName="tool-icon" title={writeToolName(locale, tool.name) ?? toolDisplayName(t, tool.name)} detail={tool.enabled ? tool.name : t.access.globallyDisabled} checked={tool.enabled && allowTool(tool)} disabled={disabled || !tool.enabled} globallyDisabled={!tool.enabled} label={t.access.allowTool} onChange={(allowed) => void updatePermission({ action: "set_tool", tool_name: tool.name, allowed })} />;
        })}
        <WriteToolGroup t={t} locale={locale} tools={tools.filter((tool) => isWriteTool(tool.name))} token={grant} busy={disabled} onChange={(allowed) => void updatePermission({ action: "set_tool", tool_name: WRITE_GROUP_TOOL, allowed })} />
        <PermissionRow icon={<FileText size={16} />} iconClassName="tool-icon" title={pt.logs} detail="" checked={grant.logs_allowed} disabled={disabled} globallyDisabled={false} label={t.access.allowTool} onChange={(allowed) => void updatePermission({ action: "set_logs", allowed })} />
      </div>
    </div>
  </>;
}

function PluginGrantDialog({ selection: { grant, mode }, t, locale, busy, onClose, onUpdate }: {
  selection: PluginDialogSelection;
  t: I18nMessages;
  locale: Locale;
  busy: boolean;
  onClose: () => void;
  onUpdate: ReturnType<typeof usePluginGrants>["update"];
}) {
  const pt = pluginMessages(locale);
  const rename = mode === "rename";
  const [name, setName] = useState(grant.plugin_name);
  const [failed, setFailed] = useState(false);
  const cleanName = name.trim();
  const canRename = cleanName.length > 0 && [...cleanName].length <= 80 && cleanName !== grant.plugin_name;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy || (rename && !canRename)) return;
    setFailed(false);
    const succeeded = await onUpdate(grant.id, rename ? { action: "rename", name: cleanName } : { action: "delete" });
    if (succeeded) onClose();
    else setFailed(true);
  }

  return (
    <Dialog.Root open onOpenChange={(open) => { if (!open && !busy) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-overlay" />
        <Dialog.Content className={clsx("policy-dialog access-dialog", !rename && "compact")}>
          <div className="dialog-titlebar"><div>
            <Dialog.Title>{rename ? pt.rename : `${pt.delete} · ${grant.plugin_name}`}</Dialog.Title>
            <Dialog.Description>{rename ? pt.renameHelp : pt.deleteHelp}</Dialog.Description>
          </div></div>
          <form onSubmit={submit}>
            {rename && <label className="field">
              <span>{pt.name}</span>
              <input autoFocus value={name} onChange={(event) => { setName(event.target.value); setFailed(false); }} maxLength={160} disabled={busy} required />
            </label>}
            {failed && <p className="field-note" role="alert">{rename ? pt.renameFailed : pt.failed}</p>}
            <footer>
              <Dialog.Close asChild><button type="button" className="button ghost" disabled={busy}>{t.common.cancel}</button></Dialog.Close>
              <button type="submit" className={clsx("button", rename ? "primary" : "danger-solid")} disabled={busy || (rename && !canRename)}>{rename ? t.access.save : pt.delete}</button>
            </footer>
          </form>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

export function PromptTokenDialog({ t, open, tokens, connections, tools, busy, error, onClose, onSelect, onCloseAutoFocus }: {
  t: I18nMessages;
  open: boolean;
  tokens: AccessTokenInfo[];
  connections: ConnectionConfig[];
  tools: McpToolInfo[];
  busy: boolean;
  error?: string;
  onClose: () => void;
  onSelect: (id: string) => void;
  onCloseAutoFocus?: (event: Event) => void;
}) {
  return (
    <Dialog.Root open={open} onOpenChange={(next) => { if (!next && !busy) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-overlay" />
        <Dialog.Content className="policy-dialog prompt-token-dialog" onCloseAutoFocus={onCloseAutoFocus}>
          <div className="dialog-titlebar">
            <div>
              <Dialog.Title>{t.access.chooseToken}</Dialog.Title>
              <Dialog.Description>{t.access.chooseTokenText}</Dialog.Description>
            </div>
            <Dialog.Close asChild><button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}><X size={18} /></button></Dialog.Close>
          </div>
          <div className="prompt-token-list">
            {enabledAccessTokens(tokens).map((token) => (
              <button type="button" key={token.id} disabled={busy} onClick={() => onSelect(token.id)}>
                <span className="token-glyph"><KeyRound size={17} /></span>
                <span><strong>{token.name}</strong><code>{shortId(token.id)} · {t.access.allowedSummary.replace("{connections}", String(allowedConnections(token, connections))).replace("{tools}", String(allowedTools(token, tools)))} · {token.last_used_at ? new Date(token.last_used_at).toLocaleString() : t.access.neverUsed}</code></span>
              </button>
            ))}
          </div>
          {error && <p className="field-note" role="alert">{error}</p>}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function PermissionRow({ icon, iconClassName, title, detail, checked, disabled, globallyDisabled, label, onChange }: { icon: React.ReactNode; iconClassName: string; title: string; detail: string; checked: boolean; disabled: boolean; globallyDisabled: boolean; label: string; onChange: (checked: boolean) => void }) {
  return <div className={clsx("access-permission-row", disabled && "disabled")}><span className={clsx(iconClassName, globallyDisabled ? "globally-disabled" : !checked && "denied")}>{icon}</span><span className="permission-copy"><strong>{title}</strong><code>{detail}</code></span><Switch.Root className="switch" checked={checked} disabled={disabled} onCheckedChange={onChange} aria-label={`${label}: ${title}`}><Switch.Thumb className="switch-thumb" /></Switch.Root></div>;
}

/**
 * The three restricted-write tools are one capability — a token can submit,
 * discover targets, and poll status or none of those. The group carries the
 * only switch; the three tools hang below it as read-only members, mirroring
 * the tree on the Tools page.
 */
function WriteToolGroup({ t, locale, tools, token, busy, onChange }: { t: I18nMessages; locale: Locale; tools: McpToolInfo[]; token: Pick<AccessTokenInfo, "denied_tools">; busy: boolean; onChange: (checked: boolean) => void }) {
  const wt = writeMessages[locale];
  if (tools.length === 0) return null;
  const globallyOn = tools.filter((tool) => tool.enabled);
  const globallyOff = globallyOn.length === 0;
  const allowed = !globallyOff && globallyOn.every((tool) => !token.denied_tools.includes(tool.name));
  return (
    <div className="access-write-group">
      <div className={clsx("access-permission-row", "access-write-group-row", busy && "disabled")}>
        <span className={clsx("tool-icon", globallyOff ? "globally-disabled" : !allowed && "denied")}><PenLine size={16} /></span>
        <span className="permission-copy"><strong>{wt.title}</strong></span>
        <Switch.Root className="switch" checked={allowed} disabled={busy || globallyOff} onCheckedChange={onChange} aria-label={wt.groupToggle}><Switch.Thumb className="switch-thumb" /></Switch.Root>
      </div>
      {tools.map((tool) => {
        const ToolIcon = toolIcon(tool.name);
        return (
          <div className={clsx("access-write-group-item", !tool.enabled && "disabled")} key={tool.name}>
            <span className={clsx("tool-icon", !tool.enabled && "globally-disabled")}><ToolIcon size={16} /></span>
            <span className="permission-copy"><strong>{writeToolName(locale, tool.name) ?? toolDisplayName(t, tool.name)}</strong><code>{tool.enabled ? tool.name : t.access.globallyDisabled}</code></span>
          </div>
        );
      })}
    </div>
  );
}

function AccessHeading({ label, count }: { label: string; count: string }) {
  return <h2 className="access-section-heading">{label}<small>{count}</small></h2>;
}

export function TokenDialog({ t, mode, name, busy, submitLabel, error, onNameChange, onClose, onSubmit, onConfirm, onCloseAutoFocus }: {
  t: I18nMessages;
  mode: TokenDialogMode;
  name: string;
  busy: boolean;
  submitLabel?: string;
  error?: string;
  onNameChange: (value: string) => void;
  onClose: () => void;
  onSubmit: (event: FormEvent) => void;
  onConfirm?: () => void;
  onCloseAutoFocus?: (event: Event) => void;
}) {
  if (!mode) return null;
  const nameMode = mode === "create" || mode === "rename";
  return (
    <Dialog.Root open onOpenChange={(open) => { if (!open && !busy) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-overlay" />
        <Dialog.Content className={clsx("policy-dialog access-dialog", !nameMode && "compact")} onCloseAutoFocus={onCloseAutoFocus}>
          <div className="dialog-titlebar">
            <div>
              <Dialog.Title>{t.access.dialogTitles[mode]}</Dialog.Title>
              <Dialog.Description>{t.access.dialogDescriptions[mode]}</Dialog.Description>
            </div>
            <Dialog.Close asChild><button type="button" className="icon-button" disabled={busy} aria-label={t.common.close}><X size={18} /></button></Dialog.Close>
          </div>
          {nameMode ? (
            <form onSubmit={onSubmit}>
              <label className="field"><span>{t.access.tokenName}</span><input autoFocus maxLength={80} value={name} onChange={(event) => onNameChange(event.target.value)} disabled={busy} required /></label>
              {error && <p className="field-note" role="alert">{error}</p>}
              <footer>
                <button type="button" className="button ghost" disabled={busy} onClick={onClose}>{t.common.cancel}</button>
                <button type="submit" className="button primary" disabled={busy || !name.trim()}>{submitLabel ?? (mode === "create" ? t.access.create : t.access.save)}</button>
              </footer>
            </form>
          ) : (
            <footer>
              <button type="button" className="button ghost" disabled={busy} onClick={onClose}>{t.common.cancel}</button>
              <button type="button" className={clsx("button", mode === "delete" ? "danger-solid" : "primary")} disabled={busy} onClick={onConfirm}>{mode === "delete" ? t.access.confirmDelete : t.access.confirmRotate}</button>
            </footer>
          )}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function shortId(id: string) { return id.replace(/-/g, "").slice(0, 8).toUpperCase(); }
function allowedConnections(token: AccessTokenInfo, connections: ConnectionConfig[]) { return connections.filter((item) => item.enabled && !token.denied_connections.includes(item.id)).length; }
function allowedTools(token: AccessTokenInfo, tools: McpToolInfo[]) { return tools.filter((item) => item.enabled && !token.denied_tools.includes(item.name)).length; }
