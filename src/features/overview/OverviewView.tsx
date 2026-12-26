import clsx from "clsx";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  ChevronRight,
  ChevronUp,
  ChevronsDown,
  Info,
  Moon,
  Play,
  Plus,
  Power,
  Square,
  X
} from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, PointerEvent as ReactPointerEvent } from "react";
import { DATABASE_LOGOS } from "../../app/assets";
import { auditStatusTone, dbTypeLabel, toolDisplayName } from "../../app/utils";
import { ListEmptyArt } from "../../components/EmptyStateArt";
import { IconTooltip, PanelIconAction } from "../../components/ui";
import { formatMessage, type I18nMessages, type Locale } from "../../i18n";
import type { AppSnapshot, AuditEvent, ConnectionConfig } from "../../types";
import { writeToolName } from "../../write-i18n";
import { auditReasonText } from "../audit/audit-write-text";
import "./overview.css";

// Must match the backend snapshot list limit (audit.rs MAX_AUDIT_LIST_EVENTS).
const AUDIT_LIST_LIMIT = 5000;
const HOURS_IN_DAY = 24;
const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = HOURS_IN_DAY * HOUR_MS;

// Spring + detent calibration: 1 wheel notch (~100-120px) visibly pulls and rebounds;
// 2 notches cleanly cross the detent and glide into place.
const SNAP_THRESHOLD_UP = 0.28;
const SNAP_THRESHOLD_DOWN = 0.72;
const WHEEL_TRAVEL_DIVISOR = 520;
const SPRING_STIFFNESS = 110;
const SPRING_DAMPING = 20;
const MIN_LOG_ROW_HEIGHT = 54;

type DustMoteStyle = CSSProperties & Record<`--${string}`, string>;

const DUST_MOTES: DustMoteStyle[] = [
  { "--mx": "-54px", "--my": "6px", "--ms": "1.8px", "--dx": "-5px", "--dy": "-34px", "--md": "3.8s", "--ml": "-0.4s", "--mo": "0.82" },
  { "--mx": "-38px", "--my": "12px", "--ms": "2.3px", "--dx": "4px", "--dy": "-42px", "--md": "4.4s", "--ml": "-1.7s", "--mo": "0.90" },
  { "--mx": "-24px", "--my": "5px", "--ms": "1.7px", "--dx": "-3px", "--dy": "-32px", "--md": "3.2s", "--ml": "-0.9s", "--mo": "0.86" },
  { "--mx": "-14px", "--my": "16px", "--ms": "2.4px", "--dx": "5px", "--dy": "-48px", "--md": "4.8s", "--ml": "-2.6s", "--mo": "0.95" },
  { "--mx": "-5px", "--my": "8px", "--ms": "1.8px", "--dx": "-4px", "--dy": "-38px", "--md": "3.5s", "--ml": "-0.2s", "--mo": "0.88" },
  { "--mx": "3px", "--my": "14px", "--ms": "2.2px", "--dx": "3px", "--dy": "-46px", "--md": "4.2s", "--ml": "-2.1s", "--mo": "0.94" },
  { "--mx": "12px", "--my": "6px", "--ms": "1.6px", "--dx": "-3px", "--dy": "-30px", "--md": "3.1s", "--ml": "-1.2s", "--mo": "0.84" },
  { "--mx": "21px", "--my": "13px", "--ms": "2.5px", "--dx": "6px", "--dy": "-50px", "--md": "5.0s", "--ml": "-3.1s", "--mo": "0.95" },
  { "--mx": "32px", "--my": "7px", "--ms": "1.8px", "--dx": "-4px", "--dy": "-36px", "--md": "3.7s", "--ml": "-0.7s", "--mo": "0.86" },
  { "--mx": "44px", "--my": "11px", "--ms": "2.1px", "--dx": "5px", "--dy": "-40px", "--md": "4.5s", "--ml": "-2.4s", "--mo": "0.84" },
  { "--mx": "58px", "--my": "5px", "--ms": "1.6px", "--dx": "4px", "--dy": "-30px", "--md": "3.9s", "--ml": "-1.5s", "--mo": "0.76" },
  { "--mx": "-30px", "--my": "22px", "--ms": "1.6px", "--dx": "3px", "--dy": "-28px", "--md": "4.1s", "--ml": "-2.9s", "--mo": "0.74" },
  { "--mx": "26px", "--my": "20px", "--ms": "1.7px", "--dx": "-5px", "--dy": "-32px", "--md": "4.6s", "--ml": "-1.9s", "--mo": "0.78" }
];

interface HourlyBucket {
  startHour: number;
  calls: number;
  blocked: number;
}

function clamp01(value: number) {
  return Math.max(0, Math.min(1, value));
}

function easeOutQuad(t: number) {
  return 1 - (1 - t) * (1 - t);
}

function easeInOutQuad(t: number) {
  return t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
}

function buildMonotoneWavePath(pts: Array<{ x: number; y: number }>, yMin: number, yMax: number) {
  const n = pts.length;
  if (n === 0) return "";
  if (n === 1) return `M ${pts[0].x.toFixed(1)},${pts[0].y.toFixed(1)}`;

  const dx = new Array<number>(n - 1);
  const dy = new Array<number>(n - 1);
  const s = new Array<number>(n - 1);
  for (let i = 0; i < n - 1; i++) {
    dx[i] = pts[i + 1].x - pts[i].x;
    dy[i] = pts[i + 1].y - pts[i].y;
    s[i] = dx[i] !== 0 ? dy[i] / dx[i] : 0;
  }

  const m = new Array<number>(n).fill(0);
  m[0] = s[0];
  m[n - 1] = s[n - 2];
  for (let i = 1; i < n - 1; i++) {
    if (s[i - 1] * s[i] <= 0) {
      m[i] = 0;
    } else {
      const w1 = 2 * dx[i] + dx[i - 1];
      const w2 = dx[i] + 2 * dx[i - 1];
      m[i] = (w1 + w2) / (w1 / s[i - 1] + w2 / s[i]);
    }
  }

  let d = `M ${pts[0].x.toFixed(1)},${pts[0].y.toFixed(1)}`;
  for (let i = 0; i < n - 1; i++) {
    const p0 = pts[i];
    const p1 = pts[i + 1];
    const h = dx[i] / 3;
    const cp1x = p0.x + h;
    const cp1y = Math.max(yMin, Math.min(yMax, p0.y + m[i] * h));
    const cp2x = p1.x - h;
    const cp2y = Math.max(yMin, Math.min(yMax, p1.y - m[i + 1] * h));
    d += ` C ${cp1x.toFixed(1)},${cp1y.toFixed(1)} ${cp2x.toFixed(1)},${cp2y.toFixed(1)} ${p1.x.toFixed(1)},${p1.y.toFixed(1)}`;
  }
  return d;
}

function formatHourLabel(hour: number) {
  return `${String(((hour % 24) + 24) % 24).padStart(2, "0")}:00`;
}

function formatRelativeTime(timestamp: string, t: I18nMessages) {
  const ts = new Date(timestamp).getTime();
  if (!Number.isFinite(ts)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return t.overview.justNow;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return formatMessage(t.overview.minutesAgo, { count: diffMin });
  const diffHours = Math.floor(diffMin / 60);
  if (diffHours < 24) return formatMessage(t.overview.hoursAgo, { count: diffHours });
  const date = new Date(ts);
  return date.toLocaleDateString(undefined, { month: "2-digit", day: "2-digit" });
}

function formatEventSummary(event: AuditEvent, t: I18nMessages, locale: Locale) {
  const parts: string[] = [];
  if (event.connection_name) parts.push(event.connection_name);
  const reasonText = auditReasonText(locale, event);
  if (reasonText) {
    parts.push(reasonText);
  } else if (event.operation && event.table) {
    parts.push(`${event.operation.toUpperCase()} ${event.table}`);
  } else if (typeof event.row_count === "number") {
    parts.push(formatMessage(t.overview.rowsCount, { count: event.row_count }));
  }
  if (typeof event.elapsed_ms === "number") {
    parts.push(`${event.elapsed_ms}ms`);
  }
  return parts.join(" · ");
}

function handleGelPointerEnter(event: ReactPointerEvent<HTMLElement>, varPrefix: "g" | "t") {
  event.currentTarget.classList.add("is-lit");
  event.currentTarget.style.setProperty(`--${varPrefix}o`, "1");
}

function handleGelPointerLeave(event: ReactPointerEvent<HTMLElement>, varPrefix: "g" | "t") {
  event.currentTarget.classList.remove("is-lit");
  event.currentTarget.style.setProperty(`--${varPrefix}o`, "0");
}

function handleGelPointerMove(event: ReactPointerEvent<HTMLElement>, varPrefix: "g" | "t") {
  const rect = event.currentTarget.getBoundingClientRect();
  event.currentTarget.style.setProperty(`--${varPrefix}x`, `${event.clientX - rect.left}px`);
  event.currentTarget.style.setProperty(`--${varPrefix}y`, `${event.clientY - rect.top}px`);
}

export function OverviewView({
  t,
  locale,
  snapshot,
  enabledConnections,
  onAdd,
  onOpenConnections,
  onOpenTools,
  onOpenAudit,
  onSelectAudit,
  onToggleServer,
  onToggleEmergency,
  busy,
  startDisabled,
  mcpActivitySequence,
  mcpActivityTone,
  showBackgroundTip,
  backgroundTipLeaving,
  backgroundTipSuccess,
  onEnableAutoStart,
  onDismissBackgroundTip
}: {
  t: I18nMessages;
  locale: Locale;
  snapshot: AppSnapshot;
  enabledConnections: number;
  recentEvents: AuditEvent[];
  onAdd: () => void;
  onOpenConnections: () => void;
  onOpenTools: () => void;
  onOpenAudit: () => void;
  onSelectAudit: (event: AuditEvent) => void;
  onCopyAgentPrompt: () => void;
  onToggleServer: () => void;
  onToggleEmergency: () => void;
  busy: boolean;
  startDisabled: boolean;
  mcpActivitySequence: number;
  mcpActivityTone: "success" | "error";
  showBackgroundTip: boolean;
  backgroundTipLeaving: boolean;
  backgroundTipSuccess: boolean;
  onEnableAutoStart: () => void;
  onDismissBackgroundTip: () => void;
}) {
  const stageRef = useRef<HTMLElement | null>(null);
  const heroStackRef = useRef<HTMLDivElement | null>(null);
  const heroRef = useRef<HTMLElement | null>(null);
  const heroTopRef = useRef<HTMLDivElement | null>(null);
  const waveCollapseRef = useRef<HTMLDivElement | null>(null);
  const waveWrapRef = useRef<HTMLDivElement | null>(null);
  const waveCanvasRef = useRef<HTMLDivElement | null>(null);
  const tilesCollapseRef = useRef<HTMLDivElement | null>(null);
  const tilesInnerRef = useRef<HTMLDivElement | null>(null);
  const logsPanelRef = useRef<HTMLElement | null>(null);
  const bottomMistRef = useRef<HTMLDivElement | null>(null);
  const expandChevronRef = useRef<HTMLSpanElement | null>(null);

  const [selectedConnId, setSelectedConnId] = useState<string | null>(null);
  const [maxCompleteRows, setMaxCompleteRows] = useState(8);
  const [waveWidth, setWaveWidth] = useState(880);
  const [isExpanded, setIsExpanded] = useState(false);
  const [showScrollCue, setShowScrollCue] = useState(false);
  const [hoverBucketIdx, setHoverBucketIdx] = useState<number | null>(null);
  const [tooltipPos, setTooltipPos] = useState<{ left: number; anchorPct: number }>({ left: 0, anchorPct: 50 });

  // Spring physics refs (kept out of React state for 60fps zero-re-render transitions)
  const physicsRef = useRef({
    waveFullH: 140,
    tilesFullH: 186,
    committedState: 0 as 0 | 1,
    pullEffort: 0,
    targetP: 0,
    visualP: 0,
    velocityP: 0,
    lastFrameTime: 0,
    rafId: 0,
    settleTimer: 0,
    cueTimer: 0,
    wheelCooldownUntil: 0
  });

  const totalConnections = snapshot.config.connections.length;
  const enabledTools = snapshot.tools.filter((tool) => tool.enabled).length;
  const startupFailed = Boolean(snapshot.startup_error);
  const emergencyDisconnect = snapshot.emergency_disconnect;
  const isRunning = snapshot.server_status.running;

  const statusLabel = startupFailed
    ? t.overview.failed
    : emergencyDisconnect
      ? t.overview.emergencyDisconnected
      : isRunning
        ? t.overview.running
        : t.overview.stopped;

  // Aggregate 24h MCP calls overall, per-connection, and into 24 hourly buckets
  const {
    callsLast24Hours,
    callsPossiblyTruncated,
    callsByConnection,
    hourlyBuckets,
    peakPerHour,
    axisHours
  } = useMemo(() => {
    const now = Date.now();
    const currentHourStart = Math.floor(now / HOUR_MS) * HOUR_MS;
    const windowStart = currentHourStart - (HOURS_IN_DAY - 1) * HOUR_MS;
    const callsCutoff = now - DAY_MS;

    const buckets: HourlyBucket[] = Array.from({ length: HOURS_IN_DAY }, (_, idx) => ({
      startHour: new Date(windowStart + idx * HOUR_MS).getHours(),
      calls: 0,
      blocked: 0
    }));

    const byConn = new Map<string, number>();
    let total24h = 0;

    for (const event of snapshot.audit_events) {
      if (!event.tool.startsWith("datanexa_")) continue;
      const ts = new Date(event.timestamp).getTime();
      if (!Number.isFinite(ts) || ts < callsCutoff) continue;

      total24h += 1;
      if (event.connection_id) {
        byConn.set(event.connection_id, (byConn.get(event.connection_id) ?? 0) + 1);
      }

      if (selectedConnId && event.connection_id !== selectedConnId) continue;

      const bucketIndex = Math.floor((ts - windowStart) / HOUR_MS);
      if (bucketIndex >= 0 && bucketIndex < HOURS_IN_DAY) {
        buckets[bucketIndex].calls += 1;
        if (event.status === "denied") {
          buckets[bucketIndex].blocked += 1;
        }
      }
    }

    const oldest = snapshot.audit_events[snapshot.audit_events.length - 1];
    const truncated = snapshot.audit_events.length >= AUDIT_LIST_LIMIT
      && Boolean(oldest && new Date(oldest.timestamp).getTime() >= callsCutoff);

    let peak = 0;
    for (const b of buckets) {
      if (b.calls > peak) peak = b.calls;
    }

    return {
      callsLast24Hours: total24h,
      callsPossiblyTruncated: truncated,
      callsByConnection: byConn,
      hourlyBuckets: buckets,
      peakPerHour: peak,
      axisHours: [
        formatHourLabel(buckets[0].startHour),
        formatHourLabel(buckets[6].startHour),
        formatHourLabel(buckets[12].startHour),
        formatHourLabel(buckets[18].startHour)
      ]
    };
  }, [snapshot.audit_events, selectedConnId]);

  // Freeze connection display order per Overview mount so live calls never make tiles jump
  const frozenOrderRef = useRef<string[]>([]);
  const orderedConnections = useMemo(() => {
    const conns = snapshot.config.connections;
    if (frozenOrderRef.current.length === 0 && conns.length > 0) {
      const sorted = [...conns].sort((a, b) => {
        if (a.enabled !== b.enabled) return a.enabled ? -1 : 1;
        const diff = (callsByConnection.get(b.id) ?? 0) - (callsByConnection.get(a.id) ?? 0);
        return diff;
      });
      frozenOrderRef.current = sorted.map((c) => c.id);
    } else if (conns.length > 0) {
      const existingSet = new Set(conns.map((c) => c.id));
      const kept = frozenOrderRef.current.filter((id) => existingSet.has(id));
      const keptSet = new Set(kept);
      for (const c of conns) {
        if (!keptSet.has(c.id)) kept.push(c.id);
      }
      frozenOrderRef.current = kept;
    } else {
      frozenOrderRef.current = [];
    }

    const map = new Map(conns.map((c) => [c.id, c]));
    return frozenOrderRef.current
      .map((id) => map.get(id))
      .filter((c): c is ConnectionConfig => Boolean(c));
  }, [snapshot.config.connections, callsByConnection]);

  // Clear selection if selected connection was removed
  useEffect(() => {
    if (selectedConnId && !snapshot.config.connections.some((c) => c.id === selectedConnId)) {
      setSelectedConnId(null);
    }
  }, [selectedConnId, snapshot.config.connections]);

  const selectedConnection = useMemo(
    () => orderedConnections.find((c) => c.id === selectedConnId) ?? null,
    [orderedConnections, selectedConnId]
  );

  const visibleLogs = useMemo(() => {
    const filtered = selectedConnId
      ? snapshot.audit_events.filter((event) => event.connection_id === selectedConnId)
      : snapshot.audit_events;
    return filtered.slice(0, maxCompleteRows);
  }, [snapshot.audit_events, selectedConnId, maxCompleteRows]);

  // Build 1:1 pixel-ratio SVG waveform geometry so circles and ripples stay perfectly round
  const waveGeometry = useMemo(() => {
    const W = Math.max(240, waveWidth);
    const H = 98;
    const padL = 4;
    const padR = 22;
    const padT = 18;
    const padB = 18;
    const sum = hourlyBuckets.reduce((acc, b) => acc + b.calls, 0);
    if (sum === 0) {
      return { empty: true, W, H, padR, padB, line: "", area: "", pts: [] as Array<{ x: number; y: number; calls: number; blocked: number; startHour: number }>, sparse: false };
    }
    const sparse = peakPerHour < 12;
    const yCeiling = sparse ? 12 : peakPerHour * 1.12;
    const pts = hourlyBuckets.map((b, i) => ({
      x: padL + (i / (HOURS_IN_DAY - 1)) * (W - padL - padR),
      y: H - padB - (b.calls / yCeiling) * (H - padT - padB),
      calls: b.calls,
      blocked: b.blocked,
      startHour: b.startHour
    }));

    const line = buildMonotoneWavePath(pts, padT - 4, H - padB);
    const area = `${line} L ${pts[pts.length - 1].x.toFixed(1)},${H - padB} L ${pts[0].x.toFixed(1)},${H - padB} Z`;
    return { empty: false, W, H, padR, padB, line, area, pts, sparse };
  }, [hourlyBuckets, peakPerHour, waveWidth]);

  const hideCue = useCallback(() => {
    window.clearTimeout(physicsRef.current.cueTimer);
    setShowScrollCue(false);
  }, []);

  const triggerCue = useCallback(() => {
    setShowScrollCue(true);
    window.clearTimeout(physicsRef.current.cueTimer);
    physicsRef.current.cueTimer = window.setTimeout(() => {
      setShowScrollCue(false);
    }, 4200);
  }, []);

  const applyCollapse = useCallback((p: number) => {
    const waveCollapse = waveCollapseRef.current;
    const waveWrap = waveWrapRef.current;
    const tilesCollapse = tilesCollapseRef.current;
    const tilesInner = tilesInnerRef.current;
    const logsPanel = logsPanelRef.current;
    const hero = heroRef.current;
    const bottomMist = bottomMistRef.current;
    const chevron = expandChevronRef.current;
    if (!waveCollapse || !waveWrap || !tilesCollapse || !tilesInner || !logsPanel || !hero) return;

    const { waveFullH, tilesFullH } = physicsRef.current;
    const clamped = clamp01(p);
    const overscroll = p - clamped;

    const wRaw = clamp01(clamped / 0.58);
    const wEased = easeOutQuad(wRaw);
    waveCollapse.style.height = wRaw === 0 ? "" : `${Math.max(0, waveFullH * (1 - wEased)).toFixed(2)}px`;
    waveCollapse.style.opacity = wRaw === 0 ? "" : `${(1 - easeOutQuad(clamp01(clamped / 0.46))).toFixed(3)}`;
    waveWrap.style.transform = wRaw === 0 ? "" : `translateY(${(-14 * wEased).toFixed(2)}px) scaleY(${(1 - 0.1 * wEased).toFixed(4)})`;

    const tRaw = clamp01((clamped - 0.04) / 0.96);
    const tEased = easeInOutQuad(tRaw);
    tilesCollapse.style.height = tRaw === 0 ? "" : `${Math.max(0, tilesFullH * (1 - tEased)).toFixed(2)}px`;
    tilesCollapse.style.opacity = tRaw === 0 ? "" : `${(1 - easeOutQuad(clamp01((clamped - 0.04) / 0.78))).toFixed(3)}`;
    tilesInner.style.transform = tRaw === 0 ? "" : `translateY(${(-18 * tEased).toFixed(2)}px) scale(${(1 - 0.04 * tEased).toFixed(4)})`;

    logsPanel.style.marginTop = tRaw === 0 ? "0px" : `${(14 * tEased).toFixed(2)}px`;

    const liftGlow = Math.sin(clamped * Math.PI);
    if (clamped === 0) {
      logsPanel.style.boxShadow = "";
      logsPanel.style.borderColor = "";
    } else {
      logsPanel.style.boxShadow = `inset 0 1px 0 var(--glass-edge), 0 ${(5 + 14 * clamped).toFixed(1)}px ${(14 + 22 * clamped).toFixed(1)}px rgba(28, 48, 80, ${(0.075 + 0.075 * clamped).toFixed(3)})`;
      logsPanel.style.borderColor = liftGlow > 0.05
        ? `color-mix(in srgb, var(--blue) ${(liftGlow * 28).toFixed(1)}%, var(--line))`
        : "";
    }

    const slabNudge = overscroll !== 0 ? -overscroll * 22 : 0;
    logsPanel.style.transform = Math.abs(slabNudge) < 0.05 ? "" : `translateY(${slabNudge.toFixed(2)}px)`;

    waveCollapse.style.pointerEvents = wRaw > 0.6 ? "none" : "";
    tilesCollapse.style.pointerEvents = tRaw > 0.6 ? "none" : "";

    hero.classList.toggle("is-pinned", clamped > 0.2);
    if (bottomMist) bottomMist.style.opacity = `${clamp01(1 - clamped * 1.45).toFixed(3)}`;
    if (chevron) chevron.style.transform = `rotate(${(180 * clamped).toFixed(1)}deg)`;

  }, []);

  const stepSpring = useCallback((now: number) => {
    const ph = physicsRef.current;
    const dt = Math.min(0.032, Math.max(0.004, (now - ph.lastFrameTime) / 1000));
    ph.lastFrameTime = now;

    const force = (ph.targetP - ph.visualP) * SPRING_STIFFNESS;
    ph.velocityP += (force - ph.velocityP * SPRING_DAMPING) * dt;
    ph.visualP += ph.velocityP * dt;

    if (Math.abs(ph.targetP - ph.visualP) < 0.0008 && Math.abs(ph.velocityP) < 0.0015) {
      ph.visualP = ph.targetP;
      ph.velocityP = 0;
      applyCollapse(ph.visualP);
      ph.rafId = 0;
      return;
    }

    applyCollapse(ph.visualP);
    ph.rafId = window.requestAnimationFrame(stepSpring);
  }, [applyCollapse]);

  const startSpring = useCallback(() => {
    const ph = physicsRef.current;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      ph.visualP = ph.targetP;
      ph.velocityP = 0;
      applyCollapse(ph.visualP);
      return;
    }
    if (ph.rafId) return;
    ph.lastFrameTime = performance.now();
    ph.rafId = window.requestAnimationFrame(stepSpring);
  }, [applyCollapse, stepSpring]);

  const commitTo = useCallback((nextState: 0 | 1, impulse = 0) => {
    const ph = physicsRef.current;
    ph.committedState = nextState;
    ph.pullEffort = nextState;
    ph.targetP = nextState;
    ph.velocityP += impulse;
    window.clearTimeout(ph.settleTimer);
    hideCue();
    setIsExpanded(nextState === 1);
    ph.wheelCooldownUntil = performance.now() + 480;
    startSpring();
  }, [hideCue, startSpring]);

  // If the background tip appears while expanded, glide back down so the tip is visible
  useEffect(() => {
    if (showBackgroundTip && !backgroundTipLeaving && physicsRef.current.committedState === 1) {
      commitTo(0, -0.2);
    }
  }, [showBackgroundTip, backgroundTipLeaving, commitTo]);

  // Measure natural collapsible heights & fixed slab row capacity on mount and resize
  const measureLayout = useCallback(() => {
    const stage = stageRef.current;
    const heroStack = heroStackRef.current;
    const heroTop = heroTopRef.current;
    const waveCollapse = waveCollapseRef.current;
    const waveWrap = waveWrapRef.current;
    const tilesCollapse = tilesCollapseRef.current;
    const tilesInner = tilesInnerRef.current;
    const logsPanel = logsPanelRef.current;
    if (!stage || !heroStack || !heroTop || !waveCollapse || !waveWrap || !tilesCollapse || !tilesInner || !logsPanel) return;

    const prevWaveH = waveCollapse.style.height;
    const prevTilesH = tilesCollapse.style.height;
    waveCollapse.style.height = "auto";
    tilesCollapse.style.height = "auto";

    const stripHeight = heroTop.offsetHeight + 30;
    heroStack.style.setProperty("--hero-strip-h", `${stripHeight}px`);

    physicsRef.current.waveFullH = waveWrap.offsetHeight + 14;
    physicsRef.current.tilesFullH = tilesInner.offsetHeight;

    const measuredWaveW = waveCanvasRef.current?.clientWidth ?? 0;
    if (measuredWaveW > 0) {
      setWaveWidth((prev) => (Math.abs(prev - measuredWaveW) < 1 ? prev : measuredWaveW));
    }

    waveCollapse.style.height = prevWaveH;
    tilesCollapse.style.height = prevTilesH;

    const stageH = stage.clientHeight;
    const pinnedHeroH = stripHeight + 2;
    // Leave 24px below the expanded logs panel so its bottom shadow diffuses cleanly
    const fixedLogsH = Math.max(320, stageH - 2 - pinnedHeroH - 14 - 24);
    logsPanel.style.height = `${fixedLogsH}px`;

    const logsChromeH = 13 + 12 + 28 + 6;
    const expandedBodyH = Math.max(MIN_LOG_ROW_HEIGHT, fixedLogsH - logsChromeH);
    const nextRows = Math.max(1, Math.floor(expandedBodyH / MIN_LOG_ROW_HEIGHT));
    const exactRowH = expandedBodyH / nextRows;
    logsPanel.style.setProperty("--overview-log-row-h", `${exactRowH.toFixed(2)}px`);
    setMaxCompleteRows((prev) => (prev === nextRows ? prev : nextRows));

    applyCollapse(physicsRef.current.visualP);
  }, [applyCollapse]);

  useLayoutEffect(() => {
    measureLayout();
    const stage = stageRef.current;
    if (!stage) return;
    const observer = new ResizeObserver(() => measureLayout());
    observer.observe(stage);
    return () => observer.disconnect();
  }, [measureLayout, totalConnections]);

  // Attach non-passive wheel listener to drive the damped spring choreography
  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;

    const onWheel = (event: WheelEvent) => {
      if (Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      if (event.ctrlKey || event.metaKey) return;
      event.preventDefault();

      const ph = physicsRef.current;
      const now = performance.now();
      if (now < ph.wheelCooldownUntil) return;

      let dy = event.deltaY;
      if (event.deltaMode === 1) dy *= 32;
      else if (event.deltaMode === 2) dy *= 320;

      const rawDelta = dy / WHEEL_TRAVEL_DIVISOR;
      ph.pullEffort = clamp01(ph.pullEffort + rawDelta);

      if (ph.committedState === 0 && ph.pullEffort >= SNAP_THRESHOLD_UP) {
        commitTo(1, 0.28);
        return;
      }
      if (ph.committedState === 1 && ph.pullEffort <= SNAP_THRESHOLD_DOWN) {
        commitTo(0, -0.28);
        return;
      }

      ph.targetP = ph.pullEffort;
      startSpring();

      window.clearTimeout(ph.settleTimer);
      ph.settleTimer = window.setTimeout(() => {
        if (ph.committedState === 0 && ph.pullEffort < SNAP_THRESHOLD_UP) {
          const didPullDown = ph.pullEffort > 0.04;
          ph.targetP = 0;
          ph.pullEffort = 0;
          startSpring();
          if (didPullDown) triggerCue();
        } else if (ph.committedState === 1 && ph.pullEffort > SNAP_THRESHOLD_DOWN) {
          ph.targetP = 1;
          ph.pullEffort = 1;
          startSpring();
        }
      }, 260);
    };

    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      stage.removeEventListener("wheel", onWheel);
      const ph = physicsRef.current;
      if (ph.rafId) window.cancelAnimationFrame(ph.rafId);
      window.clearTimeout(ph.settleTimer);
      window.clearTimeout(ph.cueTimer);
    };
  }, [commitTo, startSpring, triggerCue]);

  const handleWavePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (waveGeometry.empty) return;
    const rect = event.currentTarget.getBoundingClientRect();
    const x = Math.max(0, Math.min(rect.width, event.clientX - rect.left));
    const ratio = clamp01(x / Math.max(1, rect.width));
    const idx = Math.round(ratio * (HOURS_IN_DAY - 1));
    setHoverBucketIdx(idx);
    // Smoothly shift anchor from 0% near left edge to 100% near right edge so any text length stays inside
    const edgePad = 24;
    const anchorPct = clamp01((x - edgePad) / Math.max(1, rect.width - edgePad * 2)) * 100;
    setTooltipPos({ left: x, anchorPct });
  };

  const hoveredPoint = hoverBucketIdx !== null ? waveGeometry.pts[hoverBucketIdx] ?? null : null;

  const strokeStart = emergencyDisconnect || startupFailed ? "var(--red)" : "var(--blue)";
  const strokeEnd = emergencyDisconnect || startupFailed ? "var(--amber)" : "var(--cyan)";
  const dotColor = emergencyDisconnect || startupFailed ? "var(--red)" : "var(--cyan)";
  const lastPoint = waveGeometry.pts[waveGeometry.pts.length - 1];

  // Decide which connection tiles to display:
  // <4: all connections + dashed "+Add connection" card (fixed 4-column grid)
  // =4: all 4 connections
  // >4: top 3 connections + solid "+N more" card
  const hasMoreConnections = orderedConnections.length > 4;
  const displayedConnections = hasMoreConnections ? orderedConnections.slice(0, 3) : orderedConnections;
  const restConnections = hasMoreConnections ? orderedConnections.slice(3) : [];
  const restEnabledCount = restConnections.filter((c) => c.enabled).length;

  return (
    <section className="overview-pulse-stage" ref={stageRef}>
      {/* 1. Gelight Pulse Hero */}
      <div className="hero-stack" ref={heroStackRef}>
        <section
          ref={heroRef}
          className={clsx(
            "overview-pulse-hero",
            startupFailed ? "error" : emergencyDisconnect ? "emergency" : isRunning ? "running" : "stopped",
            showBackgroundTip && !backgroundTipLeaving && "tipped"
          )}
          title={snapshot.startup_error ?? undefined}
          onPointerEnter={(e) => handleGelPointerEnter(e, "g")}
          onPointerLeave={(e) => handleGelPointerLeave(e, "g")}
          onPointerMove={(e) => handleGelPointerMove(e, "g")}
        >
          {mcpActivitySequence > 0 && (
            <div className={clsx("mcp-activity-effect", mcpActivityTone)} key={mcpActivitySequence} aria-hidden="true">
              <i className="mcp-activity-ripple first" />
              <i className="mcp-activity-ripple second" />
              <i className="mcp-activity-sweep" />
            </div>
          )}

          <div className="overview-hero-top" ref={heroTopRef}>
            <div className="overview-status-core">
              <span className="overview-beacon">
                {startupFailed || emergencyDisconnect ? <AlertTriangle size={20} /> : <Activity size={20} />}
              </span>
              <div className="overview-status-copy">
                <div className="overview-status-lbl">{t.overview.metricServer}</div>
                <div className="overview-status-big">{statusLabel}</div>
              </div>
            </div>

            <div className="overview-hero-metrics">
              <button type="button" className="overview-metric-cell" onClick={onOpenConnections}>
                <span>{t.overview.metricConnections}</span>
                <strong>{enabledConnections}<small>/ {totalConnections}</small></strong>
              </button>
              <button type="button" className="overview-metric-cell" onClick={onOpenTools}>
                <span>{t.overview.metricTools}</span>
                <strong>{enabledTools}<small>/ {snapshot.tools.length}</small></strong>
              </button>
              <button type="button" className="overview-metric-cell" onClick={onOpenAudit}>
                <span>{t.overview.metricCallsLast24Hours}</span>
                <strong className="call-count">
                  {callsLast24Hours.toLocaleString()}
                  <small>{t.overview.callsUnit}</small>
                  {callsPossiblyTruncated && (
                    <IconTooltip label={t.overview.callsTruncatedHint}>
                      <span className="call-count-overflow" role="img" aria-label={t.overview.callsTruncatedHint} tabIndex={0}>
                        <Plus size={10} strokeWidth={2.5} />
                      </span>
                    </IconTooltip>
                  )}
                </strong>
              </button>
            </div>

            <button
              type="button"
              className={clsx("button command-button", emergencyDisconnect ? "restore" : isRunning ? "stop" : "primary")}
              onClick={emergencyDisconnect ? onToggleEmergency : onToggleServer}
              disabled={busy || startDisabled}
            >
              {emergencyDisconnect ? <Power size={16} /> : isRunning ? <Square size={15} /> : <Play size={16} />}
              {emergencyDisconnect ? t.connections.restoreConnections : isRunning ? t.server.stop : t.server.start}
            </button>
          </div>

          {/* Collapsible 24h Waveform */}
          <div className="overview-wave-collapse" ref={waveCollapseRef}>
            <div className="overview-wave-wrap" ref={waveWrapRef}>
              <div
                ref={waveCanvasRef}
                className={clsx("overview-wave-canvas", waveGeometry.empty && "is-empty")}
                onPointerMove={handleWavePointerMove}
                onPointerLeave={() => setHoverBucketIdx(null)}
              >
                <svg
                  className="overview-wave-svg"
                  viewBox={`0 0 ${waveGeometry.W} ${waveGeometry.H}`}
                  aria-hidden="true"
                >
                  {waveGeometry.empty ? (
                    <>
                      <line
                        x1="4"
                        y1={waveGeometry.H - waveGeometry.padB}
                        x2={waveGeometry.W - waveGeometry.padR}
                        y2={waveGeometry.H - waveGeometry.padB}
                        stroke="var(--line-strong)"
                        strokeWidth="1.5"
                        strokeDasharray="4 5"
                      />
                      <circle
                        cx={waveGeometry.W - waveGeometry.padR}
                        cy={waveGeometry.H - waveGeometry.padB}
                        r="4.2"
                        fill={dotColor}
                        opacity={isRunning ? 0.72 : 0.28}
                      />
                      <circle
                        className="overview-pulse-ring"
                        cx={waveGeometry.W - waveGeometry.padR}
                        cy={waveGeometry.H - waveGeometry.padB}
                        r="9.5"
                        fill="none"
                        stroke={dotColor}
                        strokeOpacity="0.32"
                      />
                    </>
                  ) : (
                    <>
                      <defs>
                        <linearGradient id="overview-wave-stroke" x1="0" y1="0" x2="1" y2="0">
                          <stop offset="0%" stopColor={strokeStart} />
                          <stop offset="100%" stopColor={strokeEnd} />
                        </linearGradient>
                        <linearGradient id="overview-wave-fill" x1="0" y1="0" x2="0" y2="1">
                          <stop offset="0%" stopColor={strokeStart} stopOpacity="0.24" />
                          <stop offset="100%" stopColor={strokeEnd} stopOpacity="0.01" />
                        </linearGradient>
                      </defs>
                      <line
                        x1="4"
                        y1={waveGeometry.H - waveGeometry.padB}
                        x2={waveGeometry.W - waveGeometry.padR}
                        y2={waveGeometry.H - waveGeometry.padB}
                        stroke="var(--line)"
                        strokeWidth="1"
                      />
                      <path d={waveGeometry.area} fill="url(#overview-wave-fill)" />
                      <path
                        d={waveGeometry.line}
                        fill="none"
                        stroke="url(#overview-wave-stroke)"
                        strokeWidth="2.4"
                        strokeLinecap="round"
                      />
                      {waveGeometry.sparse && waveGeometry.pts.filter((p) => p.calls > 0).map((p, idx) => (
                        <circle
                          key={idx}
                          cx={p.x}
                          cy={p.y}
                          r="3.2"
                          fill="var(--surface-strong)"
                          stroke={strokeStart}
                          strokeWidth="2"
                        />
                      ))}
                      {hoveredPoint && (
                        <g>
                          <line
                            x1={hoveredPoint.x}
                            y1="4"
                            x2={hoveredPoint.x}
                            y2={waveGeometry.H - waveGeometry.padB}
                            stroke="var(--blue)"
                            strokeOpacity="0.4"
                            strokeWidth="1.2"
                            strokeDasharray="3 3"
                          />
                          <circle
                            cx={hoveredPoint.x}
                            cy={hoveredPoint.y}
                            r="4.5"
                            fill="var(--surface-strong)"
                            stroke="var(--blue)"
                            strokeWidth="2.4"
                          />
                        </g>
                      )}
                      {lastPoint && (
                        <>
                          <circle cx={lastPoint.x} cy={lastPoint.y} r="4.6" fill={dotColor} />
                          <circle
                            className="overview-pulse-ring"
                            cx={lastPoint.x}
                            cy={lastPoint.y}
                            r="10.5"
                            fill="none"
                            stroke={dotColor}
                            strokeOpacity="0.4"
                          />
                        </>
                      )}
                    </>
                  )}
                </svg>

                {waveGeometry.empty && (
                  <div className="overview-wave-empty">
                    <span className="overview-wave-empty-ico" aria-hidden="true">
                      <Moon size={14} />
                    </span>
                    <span>{t.overview.noCallsLast24Hours}</span>
                  </div>
                )}

                {hoveredPoint && (
                  <div
                    className="overview-wave-tooltip"
                    style={{
                      left: `${tooltipPos.left}px`,
                      transform: `translate(${-tooltipPos.anchorPct.toFixed(1)}%, -2px)`
                    }}
                  >
                    <strong>{formatHourLabel(hoveredPoint.startHour)}–{formatHourLabel(hoveredPoint.startHour + 1)}</strong>
                    <span className="t-ok">{formatMessage(t.overview.bucketCalls, { count: hoveredPoint.calls })}</span>
                    {hoveredPoint.blocked > 0 && (
                      <span className="t-err">{formatMessage(t.overview.bucketBlocked, { count: hoveredPoint.blocked })}</span>
                    )}
                  </div>
                )}
              </div>

              <div className="overview-wave-hours">
                <span>{axisHours[0]}</span>
                <span>{axisHours[1]}</span>
                <span>{axisHours[2]}</span>
                <span>{axisHours[3]}</span>
                <span className="peak-tag">{formatMessage(t.overview.nowPeak, { peak: peakPerHour })}</span>
              </div>
            </div>
          </div>
        </section>

        {showBackgroundTip && (
          <div className={clsx("hero-tip", backgroundTipSuccess && "success", backgroundTipLeaving && "leaving")} role="status">
            <span className="hero-tip-icon">
              {backgroundTipSuccess ? <CheckCircle2 size={21} /> : <Info size={21} />}
            </span>
            <div className="hero-tip-copy">
              <strong className="hero-tip-title">
                {backgroundTipSuccess ? t.overview.backgroundRunSuccessTitle : t.overview.backgroundRunTipTitle}
              </strong>
              <p className="hero-tip-text">
                {backgroundTipSuccess ? t.overview.backgroundRunSuccessBody : t.overview.backgroundRunTip}
              </p>
            </div>
            {!backgroundTipSuccess && (
              <div className="hero-tip-actions">
                <button type="button" className="button soft" onClick={onEnableAutoStart}>
                  {t.overview.backgroundRunEnable}
                </button>
                <button type="button" className="button ghost" onClick={onDismissBackgroundTip}>
                  {t.overview.backgroundRunDismiss}
                </button>
              </div>
            )}
          </div>
        )}
      </div>

      {/* 2. Collapsible Gelight Database Connection Tiles */}
      <div className="overview-tiles-collapse" ref={tilesCollapseRef}>
        <div className="overview-tiles-inner" ref={tilesInnerRef}>
          <div className="overview-tiles-bar">
            <h2>
              {t.connections.title}
              <span className="overview-tiles-count">{totalConnections}</span>
            </h2>
            <div className="panel-actions">
              <PanelIconAction icon={<Plus size={16} />} label={t.overview.newConnection} onClick={onAdd} disabled={emergencyDisconnect} />
              <PanelIconAction icon={<ChevronRight size={16} />} label={t.overview.viewAllConnections} onClick={onOpenConnections} />
            </div>
          </div>

          <div className="overview-tiles-grid">
            {displayedConnections.map((conn) => {
              const isWritable = conn.enabled && conn.write_enabled && conn.write_tables.length > 0;
              const pillTone = !conn.enabled ? "off" : isWritable ? "write" : "on";
              const pillLabel = !conn.enabled
                ? t.overview.disabled
                : isWritable
                  ? t.overview.writable
                  : t.overview.enabled;
              const connCalls = callsByConnection.get(conn.id) ?? 0;
              const logoUrl = DATABASE_LOGOS[conn.type];

              return (
                <button
                  type="button"
                  key={conn.id}
                  className={clsx(
                    "overview-gel-tile",
                    !conn.enabled && "is-off",
                    selectedConnId === conn.id && "is-selected"
                  )}
                  onClick={() => setSelectedConnId((prev) => (prev === conn.id ? null : conn.id))}
                  onPointerEnter={(e) => handleGelPointerEnter(e, "t")}
                  onPointerLeave={(e) => handleGelPointerLeave(e, "t")}
                  onPointerMove={(e) => handleGelPointerMove(e, "t")}
                >
                  <div className="overview-db-head">
                    <span className="overview-db-logo">
                      {logoUrl && <img src={logoUrl} alt="" />}
                    </span>
                    <span className={clsx("overview-pill", pillTone)}>{pillLabel}</span>
                  </div>
                  <div className="overview-db-name">{conn.name}</div>
                  <div className="overview-db-sub">{dbTypeLabel(conn.type)}</div>
                  <div className="overview-db-foot">
                    <span className="overview-db-calls">
                      {conn.enabled ? connCalls.toLocaleString() : "—"}
                      <small>{t.overview.callsPer24h}</small>
                    </span>
                  </div>
                </button>
              );
            })}

            {totalConnections < 4 && (
              <button
                type="button"
                className="overview-gel-tile overview-add-tile"
                onClick={onAdd}
                disabled={emergencyDisconnect}
                onPointerEnter={(e) => handleGelPointerEnter(e, "t")}
                onPointerLeave={(e) => handleGelPointerLeave(e, "t")}
                onPointerMove={(e) => handleGelPointerMove(e, "t")}
              >
                <span className="overview-add-tile-ico" aria-hidden="true">
                  <Plus size={18} />
                </span>
                <span>{t.overview.addConnection}</span>
              </button>
            )}

            {hasMoreConnections && (
              <button
                type="button"
                className="overview-gel-tile overview-more-tile"
                onClick={onOpenConnections}
                onPointerEnter={(e) => handleGelPointerEnter(e, "t")}
                onPointerLeave={(e) => handleGelPointerLeave(e, "t")}
                onPointerMove={(e) => handleGelPointerMove(e, "t")}
              >
                <div>
                  <div className="overview-more-avatars">
                    {restConnections.slice(0, 3).map((c) => {
                      const logoUrl = DATABASE_LOGOS[c.type];
                      return (
                        <span className="overview-more-av" key={c.id}>
                          {logoUrl && <img src={logoUrl} alt="" />}
                        </span>
                      );
                    })}
                  </div>
                  <div className="overview-db-name">
                    {formatMessage(t.overview.moreConnections, { count: restConnections.length })}
                  </div>
                  <div className="overview-db-sub">
                    {formatMessage(t.overview.enabledCount, { count: restEnabledCount })}
                  </div>
                </div>
                <span className="overview-more-go">
                  <span>{t.overview.viewAll}</span>
                  <ChevronRight size={14} />
                </span>
              </button>
            )}
          </div>
        </div>
      </div>

      {/* 3. Fixed-Size Full Recent Activity Panel */}
      <section className="panel overview-logs-panel" ref={logsPanelRef}>
        <div className="overview-logs-head">
          <div className="overview-logs-head-left">
            <h2>{t.overview.recentLogs}</h2>
            {selectedConnection && (
              <button
                type="button"
                className="overview-filter-chip"
                onClick={() => setSelectedConnId(null)}
              >
                <span>{selectedConnection.name}</span>
                <X size={12} />
              </button>
            )}
          </div>
          <div className="panel-actions">
            <PanelIconAction
              icon={(
                <span ref={expandChevronRef} style={{ display: "inline-flex" }}>
                  <ChevronUp size={16} />
                </span>
              )}
              label={isExpanded ? t.overview.collapseRecentLogs : t.overview.expandRecentLogs}
              onClick={() => commitTo(physicsRef.current.committedState === 0 ? 1 : 0, 0)}
            />
            <PanelIconAction icon={<ChevronRight size={16} />} label={t.overview.viewAll} onClick={onOpenAudit} />
          </div>
        </div>

        <div className="overview-logs-body">
          {visibleLogs.length === 0 ? (
            <ListEmptyArt label={t.audit.emptyCompact} />
          ) : (
            visibleLogs.map((event) => {
              const tone = auditStatusTone(event);
              const title = writeToolName(locale, event.tool) ?? toolDisplayName(t, event.tool);
              const summary = formatEventSummary(event, t, locale);
              return (
                <button
                  type="button"
                  key={event.id}
                  className="overview-log-row"
                  onClick={() => onSelectAudit(event)}
                >
                  <span className={clsx("overview-log-dot", tone)} />
                  <div className="overview-log-main">
                    <div className="overview-log-tool">{title}</div>
                    {summary && <div className="overview-log-sub">{summary}</div>}
                  </div>
                  <time
                    className="overview-log-time"
                    dateTime={event.timestamp}
                    title={new Date(event.timestamp).toLocaleString()}
                  >
                    {formatRelativeTime(event.timestamp, t)}
                  </time>
                </button>
              );
            })
          )}
        </div>
      </section>

      {/* Bottom depth mist & volumetric point-light scroll cue on rebound */}
      <div className="overview-bottom-mist" ref={bottomMistRef} aria-hidden="true" />
      <div className={clsx("overview-scroll-cue", showScrollCue && "show")} aria-hidden={!showScrollCue}>
        <span className="overview-scroll-cue-glow" aria-hidden="true" />
        <span className="overview-scroll-cue-rim" aria-hidden="true" />
        <span className="overview-scroll-cue-motes" aria-hidden="true">
          {DUST_MOTES.map((moteStyle, idx) => (
            <i key={idx} style={moteStyle} />
          ))}
        </span>
        <button
          type="button"
          className="overview-scroll-cue-arrow"
          title={t.overview.scrollMoreHint}
          aria-label={t.overview.scrollMoreHint}
          tabIndex={showScrollCue ? 0 : -1}
          onClick={() => {
            hideCue();
            commitTo(1, 0);
          }}
        >
          <ChevronsDown size={19} />
        </button>
      </div>
    </section>
  );
}
