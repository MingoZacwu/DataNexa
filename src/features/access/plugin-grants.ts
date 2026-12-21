import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Locale } from "../../i18n";
import { api } from "../../lib/tauri";
import type { PluginGrant, PluginGrantUpdate } from "../../types";
import { isWriteTool, WRITE_TOOL_NAMES } from "../../write-i18n";

export const pluginMessages = (locale: Locale) => locale === "zh-CN" ? {
  title: "插件授权", loading: "正在加载插件授权…", empty: "暂无已授权的插件。", emptyHelp: "插件发起授权请求并获批后，即可在这里管理权限。", loadFailed: "无法加载插件授权。", failed: "更新插件授权失败。",
  active: "已授权", paused: "已停用", expired: "已过期", awaiting_activation: "等待插件完成连接", delete: "删除授权", deleteHelp: "删除后，插件将失去访问权限。再次使用时需要重新授权。",
  rename: "重命名插件", name: "插件名称", renameHelp: "修改本机记录的插件名称。已有审计记录和后续的写入审批也会显示新名称。", renameFailed: "无法重命名插件，请检查名称后重试。",
  logs: "读取本插件调用日志", version: "插件版本", agent: "所属 Agent", expires: "到期时间", retry: "重试"
} : {
  title: "Plugin Authorizations", loading: "Loading plugin authorizations…", empty: "No authorized plugins yet.", emptyHelp: "Once a plugin requests and receives access, you can manage its permissions here.", loadFailed: "Could not load plugin authorizations.", failed: "Could not update plugin authorization.",
  active: "Authorized", paused: "Disabled", expired: "Expired", awaiting_activation: "Waiting for the plugin to connect", delete: "Delete authorization", deleteHelp: "The plugin will lose access and must request authorization again.",
  rename: "Rename plugin", name: "Plugin name", renameHelp: "Updates the locally recorded plugin name. Existing audit events and future write approvals will also show the new name.", renameFailed: "Could not rename the plugin. Check the name and try again.",
  logs: "Read this plugin’s call logs", version: "Plugin version", agent: "Agent", expires: "Expires", retry: "Retry"
};

type GrantEdit = { id: string; update: PluginGrantUpdate };

function setMembers<T>(current: T[], values: readonly T[], present: boolean) {
  return [...current.filter((value) => !values.includes(value)), ...(present ? values : [])];
}

function applyGrantEdit(grants: PluginGrant[] | null, { id, update }: GrantEdit) {
  if (update.action === "delete") return grants?.filter((grant) => grant.id !== id) ?? null;
  return grants?.map((grant) => {
    if (grant.id !== id) return grant;
    switch (update.action) {
      case "rename":
        return { ...grant, plugin_name: update.name.trim() };
      case "set_enabled":
        return { ...grant, status: update.enabled ? "active" as const : "paused" as const };
      case "set_connection":
        return { ...grant, denied_connections: setMembers(grant.denied_connections, [update.connection_id], !update.allowed) };
      case "set_tool": {
        const names = isWriteTool(update.tool_name) ? WRITE_TOOL_NAMES : [update.tool_name];
        return { ...grant, denied_tools: setMembers(grant.denied_tools, names, !update.allowed) };
      }
      case "set_logs":
        return { ...grant, logs_allowed: update.allowed };
      case "set_write": {
        const { connection_id, operation, allowed } = update;
        const writeGrants = { ...grant.write_grants };
        const operations = setMembers(writeGrants[connection_id] ?? [], [operation], allowed);
        if (operations.length > 0) writeGrants[connection_id] = operations;
        else delete writeGrants[connection_id];
        return { ...grant, write_grants: writeGrants };
      }
    }
  }) ?? null;
}

export function usePluginGrants() {
  const [{ grants, pendingEdits }, setGrantState] = useState<{ grants: PluginGrant[] | null; pendingEdits: GrantEdit[] }>({ grants: null, pendingEdits: [] });
  const [loadFailed, setLoadFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [writeFailed, setWriteFailed] = useState(false);
  const revision = useRef(0);
  const queue = useRef(Promise.resolve());
  const queued = useRef(0);
  const dialogPending = useRef(false);
  const loadGrants = useCallback(async () => {
    const request = ++revision.current;
    try {
      const next = await api.listPluginGrants();
      if (revision.current === request) {
        setGrantState((current) => ({ ...current, grants: next }));
        setLoadFailed(false);
      }
    } catch {
      if (revision.current === request) setLoadFailed(true);
    }
  }, []);
  const refresh = useCallback(async () => {
    if (queued.current === 0) await loadGrants();
  }, [loadGrants]);
  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5000);
    return () => { revision.current++; window.clearInterval(timer); };
  }, [refresh]);

  // Apply toggles in place and persist them in order. Finishing one edit
  // must not reset newer edits or cause the list to reload.
  const visibleGrants = useMemo(() => pendingEdits.reduce(applyGrantEdit, grants), [grants, pendingEdits]);
  const update = (id: string, update: PluginGrantUpdate) => {
    if (dialogPending.current) return Promise.resolve(false);
    const dialogAction = update.action === "rename" || update.action === "delete";
    const edit = { id, update };
    queued.current++;
    revision.current++;
    if (dialogAction) {
      dialogPending.current = true;
      setBusy(true);
    } else {
      setGrantState((current) => ({ ...current, pendingEdits: [...current.pendingEdits, edit] }));
    }
    if (update.action === "set_write") setWriteFailed(false);

    const result = queue.current.then(async () => {
      let saved = false;
      try {
        await api.updatePluginGrant(id, update);
        saved = true;
        return true;
      } catch {
        if (update.action === "set_write") setWriteFailed(true);
        return false;
      } finally {
        setGrantState((current) => ({
          grants: saved ? applyGrantEdit(current.grants, edit) : current.grants,
          pendingEdits: current.pendingEdits.filter((item) => item !== edit)
        }));
        if (dialogAction) {
          dialogPending.current = false;
          setBusy(false);
        }
        queued.current--;
      }
    });
    queue.current = result.then(() => undefined);
    return result;
  };
  return { grants: visibleGrants, loadFailed, busy, writeFailed, refresh, update };
}
