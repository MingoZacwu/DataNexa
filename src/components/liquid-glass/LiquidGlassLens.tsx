import { useEffect, useId, useRef } from "react";

const scale = 30;

function displacementMap(width: number, height: number) {
  const canvas = document.createElement("canvas");
  const w = canvas.width = width * 2;
  const h = canvas.height = height * 2;
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  const pixels = ctx.createImageData(w, h);
  const r = h / 2;
  // Keep a broad refraction band even on compact capsules.
  const rimWidth = Math.max(6.5, height / 16);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      // Measure from the capsule spine so both caps stay round at any aspect ratio.
      const dx = x + .5 - Math.max(r, Math.min(w - r, x + .5));
      const dy = y + .5 - r;
      const d = Math.hypot(dx, dy);
      const inset = Math.max(0, r - d);
      const bend = (12 * Math.exp(-inset / (2 * rimWidth)) + 1.6 * (1 - inset / r)) / Math.max(d, 1);
      const p = (y * w + x) * 4;
      pixels.data[p] = 255 * (.5 - dx * bend / scale);
      pixels.data[p + 1] = 255 * (.5 - dy * bend / scale);
      pixels.data[p + 3] = 255;
    }
  }
  ctx.putImageData(pixels, 0, 0);
  return canvas.toDataURL();
}

export function LiquidGlassLens({ blur = 0 }: { blur?: number }) {
  const padding = scale / 2 + 3 * blur;
  const id = `liquid-glass-lens-${useId().replace(/:/g, "")}`;
  const svg = useRef<SVGSVGElement>(null);
  useEffect(() => {
    if (!CSS.supports("backdrop-filter", "url(#lens)") || !window.SVGFEDisplacementMapElement) return;
    const root = svg.current!;
    const element = root.parentElement!;
    const filter = root.querySelector("filter")!;
    const map = root.querySelector("feImage")!;
    const fallback = () => element.removeAttribute("data-refractive");
    map.addEventListener("error", fallback);
    const observer = new ResizeObserver(() => {
      const width = element.offsetWidth, height = element.offsetHeight;
      if (!width || !height) return;
      const image = displacementMap(width, height);
      if (!image) return;
      // Expand only the sampling area, not the map. Transforms never resize the texture.
      filter.setAttribute("width", String(width + padding * 2));
      filter.setAttribute("height", String(height + padding * 2));
      map.setAttribute("width", String(width));
      map.setAttribute("height", String(height));
      map.setAttribute("href", image);
      element.style.setProperty("--liquid-glass-lens", `url(#${id})`);
      element.setAttribute("data-refractive", "");
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
      map.removeEventListener("error", fallback);
      fallback();
      element.style.removeProperty("--liquid-glass-lens");
    };
  }, [id, padding]);

  return <svg ref={svg} width="0" height="0" aria-hidden="true" style={{ position: "absolute" }}>
    <defs>
      <filter id={id} filterUnits="userSpaceOnUse" x={-padding} y={-padding} colorInterpolationFilters="sRGB">
        <feImage x="0" y="0" preserveAspectRatio="none" result="map" />
        <feDisplacementMap in="SourceGraphic" in2="map" scale={scale} xChannelSelector="R" yChannelSelector="G" result="refracted" />
        {blur > 0 && <>
          <feGaussianBlur in="refracted" stdDeviation={blur} edgeMode="duplicate" result="softened" />
          {/* Nested glass panels can supply translucent pixels. Fill only missing alpha so the sharp row cannot bleed back through. */}
          <feFlood floodColor="var(--bg)" result="backing" />
          <feComposite in="softened" in2="backing" operator="over" />
        </>}
      </filter>
    </defs>
  </svg>;
}
