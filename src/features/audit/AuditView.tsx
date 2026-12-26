import * as Dialog from "@radix-ui/react-dialog";
import clsx from "clsx";
import { CalendarDays, ChevronLeft, ChevronRight, Clipboard, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { formatMessage, type I18nMessages, type Locale } from "../../i18n";
import type { AccessTokenInfo, AuditEvent, ConnectionConfig, McpToolInfo } from "../../types";
import type { AuditFilters } from "../../app/types";
import { auditStatusLabel, auditStatusTone, statusLabel, toolDisplayName } from "../../app/utils";
import { StatusPill } from "../../components/ui";
import { ListEmptyArt } from "../../components/EmptyStateArt";
import { auditReasonText, auditStatusFilterMatches, auditWriteStatusGroupLabel, auditWriteStatusGroups, auditWriteNextStep, auditWriteText } from "./audit-write-text";
import { writeMessages, writeToolName } from "../../write-i18n";

const AUDIT_PAGE_SIZE = 50;
const DELETED_SOURCE_FILTER = "__deleted__";

function parseAuditDate(value: string, endOfDay = false) {
  const normalized = value.trim().replace(/[年月]/g, "-").replace(/日$/, "").replace(/\//g, "-");
  if (!/^\d{4}-\d{1,2}-\d{1,2}$/.test(normalized)) return null;
  const date = new Date(`${normalized}${endOfDay ? "T23:59:59.999" : "T00:00:00"}`);
  return Number.isNaN(date.getTime()) ? null : date;
}

export function AuditDateField({ t, value, minDate, maxDate, onChange }: { t: I18nMessages; value: string; minDate?: Date | null; maxDate?: Date | null; onChange: (value: string) => void }) {
  const initial = parseAuditDate(value) ?? new Date();
  const [open, setOpen] = useState(false);
  const [month, setMonth] = useState(new Date(initial.getFullYear(), initial.getMonth(), 1));
  const fieldRef = useRef<HTMLDivElement>(null);
  const calendarRef = useRef<HTMLDivElement>(null);
  const daysInMonth = new Date(month.getFullYear(), month.getMonth() + 1, 0).getDate();
  const startOffset = new Date(month.getFullYear(), month.getMonth(), 1).getDay();
  const cells = Array.from({ length: Math.ceil((startOffset + daysInMonth) / 7) * 7 }, (_, index) => {
    const day = index - startOffset + 1;
    return day > 0 && day <= daysInMonth ? day : null;
  });
  const selectedKey = initial ? `${initial.getFullYear()}-${initial.getMonth()}-${initial.getDate()}` : "";
  const weekdays = [t.audit.weekdaySun, t.audit.weekdayMon, t.audit.weekdayTue, t.audit.weekdayWed, t.audit.weekdayThu, t.audit.weekdayFri, t.audit.weekdaySat];
  const selectDay = (day: number) => {
    const selected = new Date(month.getFullYear(), month.getMonth(), day);
    if ((minDate && selected < minDate) || (maxDate && selected > maxDate)) return;
    const formatted = `${selected.getFullYear()}/${String(selected.getMonth() + 1).padStart(2, "0")}/${String(day).padStart(2, "0")}`;
    onChange(formatted);
    setOpen(false);
  };

  useEffect(() => {
    if (!open) return;
    const closeWhenOutside = (target: EventTarget | null) => {
      if (!(target instanceof Node) || fieldRef.current?.contains(target) || calendarRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onPointerDown = (event: PointerEvent) => closeWhenOutside(event.target);
    const onKeyDown = (event: KeyboardEvent) => event.key === "Escape" && setOpen(false);
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  return (
    <div className="audit-date-field" ref={fieldRef}>
      <input className="audit-date-input" type="text" inputMode="numeric" placeholder={t.audit.datePlaceholder} value={value} onFocus={() => setOpen(true)} onChange={(event) => onChange(event.target.value)} />
      <button type="button" className="audit-date-trigger" aria-label={t.audit.selectDate} onClick={() => setOpen((current) => !current)}><CalendarDays size={16} /></button>
      {open && (
        <div className="audit-calendar" role="dialog" aria-label={t.audit.selectDate} ref={calendarRef} onPointerDown={(event) => event.stopPropagation()}>
          <div className="audit-calendar-header"><button type="button" aria-label={t.audit.previousMonth} onClick={() => setMonth(new Date(month.getFullYear(), month.getMonth() - 1, 1))}><ChevronLeft size={15} /></button><strong>{formatMessage(t.audit.calendarMonth, { year: month.getFullYear(), month: month.getMonth() + 1 })}</strong><button type="button" aria-label={t.audit.nextMonth} onClick={() => setMonth(new Date(month.getFullYear(), month.getMonth() + 1, 1))}><ChevronRight size={15} /></button></div>
          <div className="audit-calendar-weekdays">{weekdays.map((day) => <span key={day}>{day}</span>)}</div>
          <div className="audit-calendar-days">{cells.map((day, index) => {
            if (!day) return <span key={`empty-${index}`} />;
            const date = new Date(month.getFullYear(), month.getMonth(), day);
            const disabled = Boolean((minDate && date < minDate) || (maxDate && date > maxDate));
            return <button type="button" key={`${day}-${index}`} disabled={disabled} className={selectedKey === `${month.getFullYear()}-${month.getMonth()}-${day}` ? "selected" : ""} onClick={() => selectDay(day)}>{day}</button>;
          })}</div>
        </div>
      )}
    </div>
  );
}

export function AuditView({ t, locale, events, tokens, tools, connections, filters, onFiltersChange, filterOpen, onFilterOpenChange, onSelect }: { t: I18nMessages; locale: Locale; events: AuditEvent[]; tokens: AccessTokenInfo[]; tools: McpToolInfo[]; connections: ConnectionConfig[]; filters: AuditFilters; onFiltersChange: (filters: AuditFilters) => void; filterOpen: boolean; onFilterOpenChange: (open: boolean) => void; onSelect: (event: AuditEvent) => void }) {
  const text = auditWriteText[locale];
  const [page, setPage] = useState(1);
  const [draftFilters, setDraftFilters] = useState(filters);
  const auditBodyRef = useRef<HTMLDivElement>(null);
  const draftFrom = draftFilters.from ? parseAuditDate(draftFilters.from) : null;
  const draftTo = draftFilters.to ? parseAuditDate(draftFilters.to) : null;
  const invalidDateRange = Boolean(draftFrom && draftTo && draftTo < draftFrom);
  const from = filters.from ? parseAuditDate(filters.from) : null;
  const to = filters.to ? parseAuditDate(filters.to, true) : null;
  const toolOptions = [...new Set([...tools.map((tool) => tool.name), ...events.map((event) => event.tool)])];
  const filteredEvents = events.filter((event) => {
    const date = new Date(event.timestamp);
    const tokenKey = event.token_id ?? event.access_source;
    const statusMatches = auditStatusFilterMatches(filters.status, event);
    const sourceMatches = filters.token === DELETED_SOURCE_FILTER
      ? event.token_deleted
      : !filters.token || tokenKey === filters.token;
    return (!from || date >= from) && (!to || date <= to) && (!filters.tool || event.tool === filters.tool)
      && (!filters.connection || (event.connection_id ?? "") === filters.connection)
      && statusMatches && sourceMatches;
  });
  const totalPages = Math.max(1, Math.ceil(filteredEvents.length / AUDIT_PAGE_SIZE));
  const currentPage = Math.min(page, totalPages);
  const pageStart = (currentPage - 1) * AUDIT_PAGE_SIZE;
  const pageEvents = filteredEvents.slice(pageStart, pageStart + AUDIT_PAGE_SIZE);
  const pageNumbers = Array.from({ length: Math.min(3, totalPages) }, (_, index) => {
    if (totalPages <= 3) return index + 1;
    if (currentPage <= 2) return index + 1;
    if (currentPage >= totalPages - 1) return totalPages - 2 + index;
    return currentPage - 1 + index;
  });

  useEffect(() => {
    setPage((current) => Math.min(current, totalPages));
  }, [totalPages]);

  useEffect(() => {
    auditBodyRef.current?.scrollTo({ top: 0 });
  }, [currentPage]);

  useEffect(() => {
    if (filterOpen) setDraftFilters(filters);
  }, [filterOpen, filters]);

  return (
    <section className="panel page-panel list-page-panel audit-page-panel">
      <div className="audit-table">
        <div className="audit-row header">
          <span>{t.audit.time}</span>
          <span>{t.audit.requestSource}</span>
          <span>{t.audit.tool}</span>
          <span>{t.audit.connection}</span>
          <span>{t.audit.status}</span>
          <span>{t.audit.detail}</span>
        </div>
        <div className="audit-table-body" ref={auditBodyRef}>
          {filteredEvents.length === 0 ? (
            <ListEmptyArt label={t.audit.empty} />
          ) : (
            pageEvents.map((event) => (
              <button type="button" className="audit-row audit-button" key={event.id} onClick={() => onSelect(event)}>
                <span>{new Date(event.timestamp).toLocaleString(locale)}</span>
                <AuditSource t={t} event={event} />
                <span title={auditToolLabel(t, locale, event.tool)}>{event.operation ? `${event.operation.toUpperCase()} · ` : ""}{auditToolLabel(t, locale, event.tool)}</span>
                <span title={[event.connection_name ?? event.connection_id, auditTarget(event)].filter(Boolean).join(" · ")}>{event.connection_name ?? event.connection_id ?? "—"}</span>
                <span title={auditStatusLabel(t, event, locale)}>
                  <StatusPill tone={auditStatusTone(event)} label={auditStatusLabel(t, event, locale)} />
                </span>
                <span title={auditRowDetail(t, locale, event)}>{auditRowDetail(t, locale, event)}</span>
              </button>
            ))
          )}
        </div>
        {filteredEvents.length > 0 && (
          <div className="pagination-footer">
            <span>{formatMessage(t.audit.pageInfo, { page: currentPage, totalPages, total: filteredEvents.length })}</span>
            <div className="pagination-actions">
              <button type="button" className="button ghost" disabled={currentPage <= 1} onClick={() => setPage((value) => Math.max(1, value - 1))}>
                {t.common.previous}
              </button>
              <div className="page-number-actions">
                {pageNumbers.map((pageNumber) => <button type="button" key={pageNumber} className={clsx("page-number", pageNumber === currentPage && "active")} onClick={() => setPage(pageNumber)}>{pageNumber}</button>)}
              </div>
              <button type="button" className="button ghost" disabled={currentPage >= totalPages} onClick={() => setPage((value) => Math.min(totalPages, value + 1))}>
                {t.common.next}
              </button>
            </div>
          </div>
        )}
      </div>
      <Dialog.Root open={filterOpen} onOpenChange={onFilterOpenChange}>
        <Dialog.Portal>
          <Dialog.Overlay className="dialog-overlay" />
          <Dialog.Content className="policy-dialog audit-filter-dialog">
            <div className="dialog-titlebar">
              <Dialog.Title>{t.audit.filterTitle}</Dialog.Title>
              <Dialog.Close asChild>
                <button type="button" className="icon-button" aria-label={t.common.close}><X size={18} /></button>
              </Dialog.Close>
            </div>
            <div className="audit-filter-grid">
              <label><span>{t.audit.from}</span><AuditDateField t={t} value={draftFilters.from} maxDate={draftTo} onChange={(from) => setDraftFilters({ ...draftFilters, from })} /></label>
              <label><span>{t.audit.to}</span><AuditDateField t={t} value={draftFilters.to} minDate={draftFrom} onChange={(to) => setDraftFilters({ ...draftFilters, to })} /></label>
              <label><span>{t.audit.tool}</span><select value={draftFilters.tool} onChange={(event) => setDraftFilters({ ...draftFilters, tool: event.target.value })}><option value="">{t.audit.all}</option>{toolOptions.map((tool) => <option key={tool} value={tool}>{auditToolLabel(t, locale, tool)}</option>)}</select></label>
              <label><span>{t.audit.connection}</span><select value={draftFilters.connection} onChange={(event) => setDraftFilters({ ...draftFilters, connection: event.target.value })}><option value="">{t.audit.all}</option>{connections.map((connection) => <option key={connection.id} value={connection.id}>{connection.name}</option>)}</select></label>
              <label><span>{t.audit.status}</span><select value={draftFilters.status} onChange={(event) => setDraftFilters({ ...draftFilters, status: event.target.value })}>
                <option value="">{t.audit.all}</option>
                <optgroup label={t.audit.statusAccessGroup}>{(["allowed", "denied", "error", "timeout", "truncated"] as AuditEvent["status"][]).map((status) => <option key={status} value={status}>{statusLabel(t, status)}</option>)}</optgroup>
                <optgroup label={t.audit.statusWriteGroup}>{auditWriteStatusGroups.map((group) => <option key={group.value} value={group.value}>{auditWriteStatusGroupLabel(locale, group.value)}</option>)}</optgroup>
              </select></label>
              <label><span>{t.audit.requestSource}</span><select value={draftFilters.token} onChange={(event) => setDraftFilters({ ...draftFilters, token: event.target.value })}><option value="">{t.audit.all}</option>{auditTokenOptions(t, tokens, events).map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}</select></label>
            </div>
            {invalidDateRange && <p className="audit-filter-error">{t.audit.invalidDateRange}</p>}
            <div className="dialog-actions"><button type="button" className="button ghost" onClick={() => onFilterOpenChange(false)}>{t.common.cancel}</button><button type="button" className="button primary" disabled={invalidDateRange} onClick={() => { onFiltersChange(draftFilters); setPage(1); onFilterOpenChange(false); }}>{t.audit.applyFilter}</button></div>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </section>
  );
}

function isWriteAuditEvent(event: Pick<AuditEvent, "write_status" | "request_id" | "operation" | "tool">) {
  return Boolean(event.write_status || event.request_id || event.operation || event.tool === "datanexa_submit_write");
}

export function AuditDetailDialog({ t, locale, event, onClose }: { t: I18nMessages; locale: Locale; event: AuditEvent | null; onClose: () => void }) {
  const text = auditWriteText[locale];
  const writeEvent = Boolean(event && isWriteAuditEvent(event));
  const reason = event ? auditReasonText(locale, event) : null;
  const sql = event?.sql ?? null;
  return (
    <Dialog.Root open={Boolean(event)} onOpenChange={(open) => !open && onClose()}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-overlay" />
        <Dialog.Content className="audit-dialog">
          {event && (
            <>
              <div className="dialog-titlebar">
                <div>
                  <Dialog.Title>{t.audit.detailTitle}</Dialog.Title>
                  <Dialog.Description>{new Date(event.timestamp).toLocaleString(locale)}</Dialog.Description>
                </div>
                <Dialog.Close asChild>
                  <button type="button" className="icon-button" aria-label={t.common.close}>
                    <X size={18} />
                  </button>
                </Dialog.Close>
              </div>

              <dl className="detail-grid">
                <div>
                  <dt className="audit-source-label">{t.audit.requestSource}<AuditSourceBadge t={t} event={event} /></dt>
                  <dd><AuditSource t={t} event={event} variant="detail" /></dd>
                </div>
                <div>
                  <dt>{t.audit.tool}</dt>
                  <dd>{auditToolLabel(t, locale, event.tool)}</dd>
                </div>
                <div>
                  <dt>{t.audit.connection}</dt>
                  <dd>{event.connection_name ?? event.connection_id ?? "—"}</dd>
                </div>
                <div>
                  <dt>{t.audit.status}</dt>
                  <dd><StatusPill tone={auditStatusTone(event)} label={auditStatusLabel(t, event, locale)} /></dd>
                </div>
                {writeEvent ? (
                  <>
                    <div><dt>{text.operation}</dt><dd>{event.operation?.toUpperCase() ?? "—"}</dd></div>
                    <div><dt>{text.target}</dt><dd>{auditTarget(event) || "—"}</dd></div>
                    <div><dt>{text.updatedAt}</dt><dd>{event.updated_at ? new Date(event.updated_at).toLocaleString(locale) : "—"}</dd></div>
                    <div><dt>{text.affectedRows}</dt><dd>{event.row_count ?? text.notReported}</dd></div>
                  </>
                ) : (
                  <div className="detail-grid-wide">
                    <dt>{t.audit.elapsedRows}</dt>
                    <dd>{formatMessage(t.audit.elapsedRowsValue, { elapsed: event.elapsed_ms ?? 0, rows: event.row_count ?? 0 })}</dd>
                  </div>
                )}
                {event.reason_code && !writeEvent && <div><dt>{text.reasonCode}</dt><dd><code>{event.reason_code}</code></dd></div>}
              </dl>

              {reason && (
                <div className="detail-section">
                  <h3>{t.audit.reason}</h3>
                  <p>{reason}</p>
                </div>
              )}

              {event.request_reason && (
                <div className="detail-section">
                  <div className="detail-section-head">
                    <h3>{text.requestReason}</h3>
                    <span className="detail-section-sep" aria-hidden="true">·</span>
                    <span className="detail-section-hint">{writeMessages[locale].untrustedInput}</span>
                  </div>
                  <p>{event.request_reason}</p>
                </div>
              )}

              {writeEvent && (event.outcome_unknown || event.write_status === "unknown") && (
                <div className="detail-section">
                  <h3>{text.outcome}</h3>
                  <p>{text.outcomeUnknown}</p>
                </div>
              )}

              <div className="detail-section audit-sql-section">
                <div className="detail-section-title">
                  <h3>SQL</h3>
                  {sql && (
                    <button type="button" className="button ghost" onClick={() => navigator.clipboard.writeText(sql)}>
                      <Clipboard size={15} />
                      {t.common.copy}
                    </button>
                  )}
                </div>
                {sql ? <pre>{sql}</pre> : <p className="muted">{t.audit.noSql}</p>}
              </div>
            </>
          )}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function auditToolLabel(t: I18nMessages, locale: Locale, tool: string) {
  return writeToolName(locale, tool) ?? toolDisplayName(t, tool);
}

function auditTarget(event: AuditEvent) {
  return [event.schema, event.table].filter(Boolean).join(".");
}

function auditRowDetail(t: I18nMessages, locale: Locale, event: AuditEvent) {
  const reason = auditReasonText(locale, event);
  const writeEvent = isWriteAuditEvent(event);
  const details = [
    writeEvent ? null : event.reason_code,
    reason === event.reason_code ? null : reason,
    auditTarget(event),
  ].filter(Boolean);
  return details.length ? details.join(" · ") : event.write_status
    ? auditWriteNextStep(locale, event)
    : formatMessage(t.common.rowsElapsed, { rows: event.row_count ?? 0, elapsed: event.elapsed_ms ?? 0 });
}

function accessSourceLabel(t: I18nMessages, source: string) {
  if (source === "legacy") return t.access.legacyRequest;
  if (source === "unauthenticated") return t.access.unauthenticatedRequest;
  if (source === "system") return t.access.systemRequest;
  return source;
}

type AuditSourceKind = "token" | "plugin" | "system" | "legacy" | "unauthenticated";

type AuditSourceInfo = {
  kind: AuditSourceKind;
  badge: string;
  name: string | null;
  fullName: string | null;
  tooltip: string;
  deleted: boolean;
};

/** Plugin audit names are stored as "<agent> / <plugin>". */
function splitPluginName(tokenName?: string | null) {
  if (!tokenName) return { pluginName: null, agentName: null };
  const separator = tokenName.indexOf(" / ");
  if (separator < 0) return { pluginName: tokenName, agentName: null };
  return {
    pluginName: tokenName.slice(separator + 3) || null,
    agentName: tokenName.slice(0, separator) || null
  };
}

function auditSourceInfo(t: I18nMessages, event: AuditEvent): AuditSourceInfo {
  const deleted = event.token_deleted;
  if (event.access_source === "plugin_api") {
    const { pluginName, agentName } = splitPluginName(event.token_name);
    const agentLabel = agentName ? formatMessage(t.audit.pluginWithAgent, { agent: agentName }) : null;
    const fullName = pluginName && agentLabel ? `${pluginName} (${agentLabel})` : pluginName ?? agentLabel;
    const tooltip = [agentName, pluginName].filter(Boolean).join(" / ") || t.audit.sourcePlugin;
    return {
      kind: "plugin",
      badge: t.audit.sourcePlugin,
      name: pluginName ?? agentLabel,
      fullName,
      tooltip: deleted ? `${tooltip} (${t.access.deletedSuffix})` : tooltip,
      deleted
    };
  }
  if (event.token_id) {
    const name = event.token_name || null;
    const tooltip = [name ?? t.audit.sourceToken, deleted ? `(${t.access.deletedSuffix})` : null].filter(Boolean).join(" ");
    return {
      kind: "token",
      badge: t.audit.sourceToken,
      name,
      fullName: name,
      tooltip,
      deleted
    };
  }
  const label = accessSourceLabel(t, event.access_source);
  const kind: AuditSourceKind = event.access_source === "system" ? "system" : event.access_source === "legacy" ? "legacy" : "unauthenticated";
  return {
    kind,
    badge: kind === "system" ? t.audit.sourceSystem : kind === "legacy" ? t.audit.sourceLegacy : t.audit.sourceUnauthenticated,
    name: null,
    fullName: null,
    tooltip: label,
    deleted
  };
}

function AuditSourceBadge({ t, event }: { t: I18nMessages; event: AuditEvent }) {
  const source = auditSourceInfo(t, event);
  return <span className={clsx("source-badge", source.kind)}>{source.badge}</span>;
}

function AuditSource({ t, event, variant = "list" }: { t: I18nMessages; event: AuditEvent; variant?: "list" | "detail" }) {
  const source = auditSourceInfo(t, event);
  const label = variant === "detail" ? source.fullName : source.name;
  return (
    <span className={clsx("audit-source", source.deleted && "deleted")} title={source.tooltip}>
      {variant === "list" && <span className={clsx("source-badge", source.kind)}>{source.badge}</span>}
      {label && <span className="audit-source-name">{label}</span>}
      {source.deleted && <span className="audit-source-deleted">{t.access.deletedSuffix}</span>}
      {variant === "detail" && !source.fullName && !source.deleted && <span className="audit-source-name muted">—</span>}
    </span>
  );
}

function auditTokenOptions(t: I18nMessages, tokens: AccessTokenInfo[], events: AuditEvent[]) {
  const options = new Map<string, string>();
  for (const token of tokens) {
    options.set(token.id, token.name);
  }
  let hasDeleted = false;
  for (const event of events) {
    // Deleted tokens and plugins are grouped into a single option so the list
    // stays short while their audit history is still reachable.
    if (event.token_deleted) {
      hasDeleted = true;
      continue;
    }
    const value = event.token_id ?? event.access_source;
    if (options.has(value)) continue;
    const source = auditSourceInfo(t, event);
    const label = source.kind === "system" || source.kind === "legacy" || source.kind === "unauthenticated"
      ? source.tooltip
      : source.fullName ?? source.badge;
    options.set(value, label);
  }
  const result = [...options].map(([value, label]) => ({ value, label }));
  if (hasDeleted) result.push({ value: DELETED_SOURCE_FILTER, label: t.audit.deletedSources });
  return result;
}
