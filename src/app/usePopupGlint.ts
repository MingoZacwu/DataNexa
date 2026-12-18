import { useEffect } from "react";

const popupSelector = ".connection-dialog, .policy-dialog, .audit-dialog, .audit-calendar, .language-menu";

function popupSurface(target: EventTarget | null) {
  return target instanceof Element ? target.closest<HTMLElement>(popupSelector) : null;
}

export function usePopupGlint() {
  useEffect(() => {
    const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
    let active: HTMLElement | null = null;
    let pending: { surface: HTMLElement; x: number; y: number } | null = null;
    let frame = 0;

    function setActive(surface: HTMLElement | null) {
      if (active === surface) return;
      if (active) delete active.dataset.popupGlint;
      active = surface;
      if (active) active.dataset.popupGlint = "";
    }

    function clear() {
      if (frame) window.cancelAnimationFrame(frame);
      frame = 0;
      pending = null;
      // Preserve the last coordinates while the light fades out.
      setActive(null);
    }

    function paint() {
      frame = 0;
      const sample = pending;
      pending = null;
      if (!sample?.surface.isConnected) return setActive(null);
      const { surface, x, y } = sample;
      const bounds = surface.getBoundingClientRect();
      if (x < bounds.left || x >= bounds.right || y < bounds.top || y >= bounds.bottom) return setActive(null);
      surface.style.setProperty("--popup-glint-position", `${(x - bounds.left) / bounds.width * 100}% ${(y - bounds.top) / bounds.height * 100}%`);
      setActive(surface);
    }

    function move(event: PointerEvent) {
      if (event.pointerType !== "mouse" || reducedMotion.matches) return;
      const surface = popupSurface(event.target);
      if (!surface) return clear();
      pending = { surface, x: event.clientX, y: event.clientY };
      if (!frame) frame = window.requestAnimationFrame(paint);
    }

    function leave(event: PointerEvent) {
      const surface = pending?.surface ?? active;
      if (event.pointerType === "mouse" && surface && popupSurface(event.relatedTarget) !== surface) clear();
    }

    // Resolve the nearest surface even across portals and nested popups.
    document.addEventListener("pointermove", move, { capture: true, passive: true });
    document.addEventListener("pointerout", leave, true);
    document.addEventListener("pointercancel", clear, true);
    window.addEventListener("blur", clear);
    reducedMotion.addEventListener("change", clear);
    return () => {
      document.removeEventListener("pointermove", move, true);
      document.removeEventListener("pointerout", leave, true);
      document.removeEventListener("pointercancel", clear, true);
      window.removeEventListener("blur", clear);
      reducedMotion.removeEventListener("change", clear);
      clear();
    };
  }, []);
}
