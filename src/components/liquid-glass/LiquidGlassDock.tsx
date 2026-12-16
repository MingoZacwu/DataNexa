import { useEffect, useLayoutEffect, useRef, type CSSProperties, type PointerEvent } from "react";
import { createPortal } from "react-dom";
import type { LucideIcon } from "lucide-react";
import { LiquidGlassLens } from "./LiquidGlassLens";
import "./liquid-glass-dock.css";

type DockTab = { label: string; title?: string; icon: LucideIcon };
type Drag = { pointerId: number; origin: number; position: number; slot: number; target: number };
type Spring = { value: number; velocity: number };

function step(spring: Spring, dt: number) {
  spring.velocity -= (640 * spring.value + 14 * spring.velocity) * dt;
  spring.value = Math.max(-1, Math.min(1, spring.value + spring.velocity * dt));
  if (Math.abs(spring.value) === 1) spring.velocity = 0;
  return Math.abs(spring.value) > .002 || Math.abs(spring.velocity) > .05;
}

function createJelly(slider: HTMLElement, reducedMotion: MediaQueryList) {
  const tail = { value: 0, velocity: 0 };
  const stretch = { value: 0, velocity: 0 };
  let frame = 0, lastTime = 0;
  function tick(now: number) {
    const dt = Math.max(0, Math.min(.032, (now - lastTime) / 1000));
    lastTime = now;
    const moving = step(tail, dt);
    const flexing = step(stretch, dt);
    if (reducedMotion.matches || (!moving && !flexing)) {
      slider.style.removeProperty("transform");
      tail.value = tail.velocity = stretch.value = stretch.velocity = frame = 0;
      return;
    }
    // Keep the spring separate from CSS translate so deformation cannot shift the snap point.
    const amount = stretch.value;
    const scaleX = 1 + amount * (amount > 0 ? .30 : .16);
    const scaleY = 1 - amount * (amount > 0 ? .16 : .20);
    slider.style.transform = `translateX(${tail.value * 16}px) scale(${scaleX}, ${scaleY})`;
    frame = requestAnimationFrame(tick);
  }
  return {
    push(delta: number) {
      if (!delta || reducedMotion.matches) return;
      const reversing = tail.value * Math.sign(delta) > .1;
      tail.velocity -= delta * 1.5;
      stretch.velocity += Math.abs(delta) * (reversing ? -1.5 : 1.5);
      if (!frame) {
        lastTime = performance.now();
        frame = requestAnimationFrame(tick);
      }
    },
    dispose() { cancelAnimationFrame(frame); }
  };
}

export function LiquidGlassDock({ panelId, label, tabs, index, onChange, scrollSelector }: {
  panelId: string;
  label: string;
  tabs: readonly DockTab[];
  scrollSelector: string;
  index: number;
  onChange: (index: number) => void;
}) {
  const dockRef = useRef<HTMLElement>(null);
  const sliderRef = useRef<HTMLSpanElement>(null);
  const drag = useRef<Drag | null>(null);
  const jelly = useRef<ReturnType<typeof createJelly>>();
  const floatTimer = useRef<number>();

  useLayoutEffect(() => {
    const panel = document.getElementById(panelId)!;
    const dock = dockRef.current!;
    const stage = panel.closest(".view-stage");
    let frame = 0;

    function positionDock() {
      const bounds = panel.getBoundingClientRect();
      dock.style.left = `${bounds.left + bounds.width / 2}px`;
      dock.style.setProperty("--panel-bottom", `${bounds.bottom}px`);
    }

    // ResizeObserver does not report the stage's entrance transform.
    function followEntrance() {
      positionDock();
      if (stage?.getAnimations().some((animation) => animation.playState === "running")) {
        frame = requestAnimationFrame(followEntrance);
      }
    }

    followEntrance();
    const observer = new ResizeObserver(positionDock);
    observer.observe(panel);
    window.addEventListener("resize", positionDock);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      window.removeEventListener("resize", positionDock);
    };
  }, [panelId]);

  function holdGlass(duration: number) {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const dock = dockRef.current!;
    window.clearTimeout(floatTimer.current);
    dock.dataset.floating = "";
    floatTimer.current = window.setTimeout(() => delete dock.dataset.floating, duration);
  }

  function moveSlider(clientX: number) {
    const current = drag.current!;
    const travel = current.slot * (tabs.length - 1);
    const position = Math.max(0, Math.min(travel, clientX - current.origin));
    jelly.current?.push(position - current.position);
    current.position = position;
    const progress = position / current.slot;
    current.target = Math.round(progress);
    const dock = dockRef.current!;
    dock.style.setProperty("--progress", `${progress * 100}%`);
    dock.querySelectorAll("button").forEach((button, i) => button.toggleAttribute("data-preview", i === current.target));
  }

  function updateGlint(event: PointerEvent<HTMLElement>) {
    const dock = event.currentTarget;
    // Pointer capture keeps delivering moves after the pointer leaves the capsule.
    if (dock.hasPointerCapture(event.pointerId) && !dock.contains(document.elementFromPoint(event.clientX, event.clientY))) {
      delete dock.dataset.glint;
      return;
    }
    const bounds = dock.getBoundingClientRect();
    dock.style.setProperty("--glint", `${(event.clientX - bounds.left) / bounds.width * 100}%`);
    dock.dataset.glint = "";
  }

  function startDrag(event: PointerEvent<HTMLElement>) {
    const dock = event.currentTarget;
    dock.dataset.pointerInput = "";
    if (drag.current || event.button !== 0 || !event.isPrimary || !(event.target as Element).closest("[aria-selected=true]")) return;
    event.preventDefault();
    window.clearTimeout(floatTimer.current);
    delete dock.dataset.floating;
    const slot = sliderRef.current!.offsetWidth;
    const position = index * slot;
    drag.current = { pointerId: event.pointerId, origin: event.clientX - position, position, slot, target: index };
    dock.setPointerCapture(event.pointerId);
    dock.dataset.dragging = "";
    moveSlider(event.clientX);
  }

  function clearDrag() {
    if (!drag.current) return;
    const dock = dockRef.current!;
    const { pointerId } = drag.current;
    drag.current = null;
    if (dock.hasPointerCapture(pointerId)) dock.releasePointerCapture(pointerId);
    delete dock.dataset.dragging;
    dock.style.removeProperty("--progress");
    dock.querySelectorAll("button").forEach((button) => button.removeAttribute("data-preview"));
  }

  useEffect(() => {
    const dock = dockRef.current!;
    jelly.current = createJelly(sliderRef.current!, matchMedia("(prefers-reduced-motion: reduce)"));
    function keyDown(event: KeyboardEvent) {
      delete dock.dataset.pointerInput;
      if (event.key === "Escape") clearDrag();
    }
    function wheel(event: WheelEvent) {
      if (event.ctrlKey || !event.deltaY) return;
      const page = document.getElementById(panelId)?.querySelector<HTMLElement>(scrollSelector);
      if (!page || page.scrollHeight <= page.clientHeight) return;
      event.preventDefault();
      page.scrollTop += event.deltaY * [1, 16, page.clientHeight][event.deltaMode];
    }
    function handleBlur() {
      delete dock.dataset.glint;
      clearDrag();
    }
    window.addEventListener("keydown", keyDown);
    window.addEventListener("blur", handleBlur);
    dock.addEventListener("wheel", wheel, { passive: false });
    return () => {
      window.removeEventListener("keydown", keyDown);
      window.removeEventListener("blur", handleBlur);
      dock.removeEventListener("wheel", wheel);
      window.clearTimeout(floatTimer.current);
      jelly.current?.dispose();
    };
  }, [panelId, scrollSelector]);

  // The panel anchors the dock, but its scroll and clipping boundaries must not contain the shadow.
  return createPortal(
    <nav ref={dockRef} className="liquid-glass-dock" role="tablist" aria-label={label}
      style={{ "--dock-count": tabs.length, "--rest": `${index * 100}%` } as CSSProperties}
      onPointerEnter={updateGlint}
      onPointerDown={startDrag}
      onPointerMove={(event) => {
        if (drag.current?.pointerId === event.pointerId) moveSlider(event.clientX);
        updateGlint(event);
      }}
      onPointerLeave={(event) => { delete event.currentTarget.dataset.glint; }}
      onPointerCancel={(event) => { delete event.currentTarget.dataset.glint; }}
      onLostPointerCapture={(event) => { if (drag.current?.pointerId === event.pointerId) clearDrag(); }}
      onPointerUp={(event) => {
        if (drag.current?.pointerId !== event.pointerId) return;
        moveSlider(event.clientX);
        const { target } = drag.current;
        clearDrag();
        holdGlass(180);
        if (target !== index) onChange(target);
        event.currentTarget.querySelectorAll("button")[target].focus({ preventScroll: true });
      }}>
      <LiquidGlassLens blur={3} />
      <span className="liquid-glass-dock-glint" aria-hidden="true" />
      <span className="liquid-glass-slider" ref={sliderRef} aria-hidden="true">
        <span className="liquid-glass-slider-lens"><LiquidGlassLens /></span>
      </span>
      {tabs.map(({ icon: Icon, label, title }, i) => (
        <button type="button" key={i} id={`${panelId}-tab-${i}`} role="tab" aria-label={title ?? label} aria-controls={panelId}
          aria-selected={index === i} tabIndex={index === i ? 0 : -1}
          onClick={() => {
            if (drag.current || index === i) return;
            holdGlass(260);
            jelly.current?.push(Math.sign(i - index) * 16);
            onChange(i);
          }}
          onKeyDown={(event) => {
            if (drag.current || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
            event.preventDefault();
            const direction = event.key === "ArrowRight" ? 1 : -1;
            const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1 : (i + direction + tabs.length) % tabs.length;
            if (next !== index) onChange(next);
            dockRef.current!.querySelectorAll("button")[next].focus();
          }}>
          <Icon size={20} aria-hidden="true" />{label}
        </button>
      ))}
    </nav>,
    document.body
  );
}
