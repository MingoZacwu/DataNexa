import { useId } from "react";

export function AccessListEmpty({ kind, label }: { kind: "plugin" | "token"; label: string }) {
  const id = useId();
  return (
    <div className="access-list-empty">
      <svg viewBox="0 0 220 144" aria-hidden="true" focusable="false">
        <defs>
          <radialGradient id={`${id}-halo`}>
            <stop stopColor="var(--blue-2)" stopOpacity=".29" />
            <stop offset="1" stopColor="var(--blue-2)" stopOpacity="0" />
          </radialGradient>
          <linearGradient id={`${id}-glass`} x1="0" y1="0" x2="1" y2="1">
            <stop stopColor="var(--access-art-glass-top, var(--surface-strong))" stopOpacity=".9" />
            <stop offset=".47" stopColor="var(--access-art-glass-mid, var(--blue-2))" stopOpacity="var(--access-art-glass-opacity, .13)" />
            <stop offset=".78" stopColor="var(--access-art-glass-mid, var(--blue-2))" stopOpacity="var(--access-art-glass-tail-opacity, .06)" />
            <stop offset="1" stopColor="var(--violet)" stopOpacity=".27" />
          </linearGradient>
          <linearGradient id={`${id}-sheen`} x1="0" y1="0" x2="0" y2="1">
            <stop stopColor="white" stopOpacity=".48" />
            <stop offset="1" stopColor="white" stopOpacity="0" />
          </linearGradient>
          <linearGradient id={`${id}-rim`} x1="0" y1="0" x2=".85" y2="1">
            <stop stopColor="var(--access-art-rim, var(--surface-strong))" />
            <stop offset=".6" stopColor="var(--access-art-rim, var(--blue-2))" stopOpacity=".45" />
            <stop offset="1" stopColor="var(--violet)" stopOpacity=".32" />
          </linearGradient>
          <radialGradient id={`${id}-orb`} cx="32%" cy="24%" r="76%">
            <stop stopColor="white" stopOpacity=".9" />
            <stop offset=".46" stopColor="var(--blue-2)" stopOpacity=".48" />
            <stop offset="1" stopColor="var(--violet)" stopOpacity=".58" />
          </radialGradient>
          <filter id={`${id}-shadow`} x="-35%" y="-45%" width="170%" height="200%">
            <feDropShadow dx="0" dy="8" stdDeviation="9" floodColor="var(--blue)" floodOpacity=".17" />
          </filter>
        </defs>
        <ellipse cx="110" cy="74" rx="101" ry="68" fill={`url(#${id}-halo)`} />
        <ellipse cx="110" cy="77" rx="88" ry="37" transform="rotate(-17 110 77)" fill="none" stroke="var(--blue-2)" strokeOpacity=".27" strokeDasharray="2 4" />
        <circle cx="43" cy="42" r="8" fill={`url(#${id}-orb)`} stroke={`url(#${id}-rim)`} />
        <circle cx="180" cy="92" r="11" fill={`url(#${id}-orb)`} stroke={`url(#${id}-rim)`} />
        <circle cx="61" cy="116" r="3" fill="var(--blue-2)" opacity=".4" />
        <path d="M172 33v12m-6-6h12" stroke="var(--blue-2)" strokeOpacity=".64" strokeWidth="1.5" strokeLinecap="round" />
        <rect x="64" y="39" width="96" height="63" rx="15" transform="rotate(-14 112 71)" fill={`url(#${id}-glass)`} stroke={`url(#${id}-rim)`} />
        <g transform="rotate(8 111 77)" filter={`url(#${id}-shadow)`}>
          <rect x="62" y="46" width="98" height="62" rx="15" fill={`url(#${id}-glass)`} stroke={`url(#${id}-rim)`} strokeWidth="1.4" />
          <path d="M65 61a12 12 0 0 1 12-12h68a12 12 0 0 1 12 12v2c-24 13-60 15-92 9z" fill={`url(#${id}-sheen)`} />
          <path d="M68 63a11 11 0 0 1 11-11h62" fill="none" stroke="white" strokeOpacity=".6" strokeLinecap="round" />
          <rect x="75" y="61" width="32" height="32" rx="10" fill="var(--blue-2)" fillOpacity=".13" stroke={`url(#${id}-rim)`} />
          <g transform="translate(91 77)" fill="none" stroke="var(--access-art-detail, #edf8ff)" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
            {kind === "plugin"
              ? <path d="M-3-8v5m6-5v5M-6-3H6v3a6 6 0 0 1-12 0zm6 9v3" />
              : <path d="M0 1a4.5 4.5 0 1 0-3-3l-5 5v4h4V4h3z" />}
          </g>
          <path d="M117 71h24m-24 6h17m-17 6h20" fill="none" stroke="var(--access-art-detail, #edf8ff)" strokeOpacity=".63" strokeWidth="2.5" strokeLinecap="round" />
        </g>
      </svg>
      <p>{label}</p>
    </div>
  );
}
