import { useEffect, useLayoutEffect, useRef, type CSSProperties, type PointerEvent } from "react";
import { createPortal } from "react-dom";
import type { LucideIcon } from "lucide-react";
import "./capsule-dock.css";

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
  let edge = 0;
  let edgeTarget = 0;
  let lastTime: number | undefined;
  function tick(now: number) {
    if (reducedMotion.matches) {
      slider.style.removeProperty("transform");
      tail.value = tail.velocity = stretch.value = stretch.velocity = edge = edgeTarget = 0;
      lastTime = undefined;
      return false;
    }
    if (lastTime === undefined) return false;
    const dt = Math.max(0, Math.min(.032, (now - lastTime) / 1000));
    const moving = step(tail, dt);
    const flexing = step(stretch, dt);
    const easing = Math.abs(edgeTarget - edge) > .002;
    edge = easing ? edge + (edgeTarget - edge) * (1 - Math.exp(-dt / .04)) : edgeTarget;
    if (!moving && !flexing) tail.value = tail.velocity = stretch.value = stretch.velocity = 0;
    const active = moving || flexing || easing;
    lastTime = active ? now : undefined;
    if (!active && !edge) {
      slider.style.removeProperty("transform");
      return false;
    }
    // Keep the snap point fixed while the surface stretches toward the pulled edge.
    const amount = stretch.value;
    const tension = Math.abs(edge);
    const scaleX = (1 + amount * (amount > 0 ? .30 : .16)) * (1 + tension * .08);
    const scaleY = (1 - amount * (amount > 0 ? .16 : .20)) * (1 - tension * .03);
    slider.style.transform = `translateX(${tail.value * 16}px) translateX(${edge * 5}%) scale(${scaleX}, ${scaleY})`;
    return active;
  }
  return {
    tick,
    push(delta: number, overshoot = 0) {
      if (reducedMotion.matches) return;
      const nextEdge = overshoot / (24 + Math.abs(overshoot));
      if (delta) {
        const reversing = tail.value * Math.sign(delta) > .1;
        tail.velocity -= delta * 1.5;
        stretch.velocity += Math.abs(delta) * (reversing ? -1.5 : 1.5);
      }
      if (delta || nextEdge !== edgeTarget) lastTime ??= performance.now();
      edgeTarget = nextEdge;
    }
  };
}

function createAccentPainter(dock: HTMLElement, capsule: HTMLElement) {
  const tabs = Array.from(dock.querySelectorAll("button"), (button) => ({
    button,
    accent: button.querySelector<HTMLElement>(".capsule-dock-tab-accent")!
  }));
  return () => {
    const box = capsule.getBoundingClientRect();
    const slots = tabs.map(({ button }) => button.getBoundingClientRect());
    if (!slots.length || !slots[0].width || !box.width) return;
    // Undo the dock's own lift before expressing the rendered capsule in each tab's coordinates.
    const toLocal = tabs[0].button.offsetWidth / slots[0].width;
    const radiusX = parseFloat(getComputedStyle(capsule).borderTopLeftRadius) * box.width / capsule.offsetWidth * toLocal;
    const radiusY = box.height * toLocal / 2;
    tabs.forEach(({ button, accent }, i) => {
      const slot = slots[i];
      const overlap = Math.min(box.right, slot.right) - Math.max(box.left, slot.left);
      const insets = [box.top - slot.top, slot.right - box.right, slot.bottom - box.bottom, box.left - slot.left];
      accent.style.clipPath = overlap <= 0 ? "inset(0 100% 0 0)" :
        `inset(${insets.map((value) => `${value * toLocal}px`).join(" ")} round ${radiusX}px / ${radiusY}px)`;
      const coverage = Math.max(0, Math.min(1, ((overlap - slot.width / 2) * toLocal + 12) / 24));
      button.style.setProperty("--icon-scale", `${1 + .09 * coverage}`);
    });
  };
}

export function CapsuleDock({ panelId, label, tabs, index, onChange, scrollSelector, hidden = false }: {
  panelId: string;
  label: string;
  tabs: readonly DockTab[];
  scrollSelector: string;
  index: number;
  onChange: (index: number) => void;
  hidden?: boolean;
}) {
  const dockRef = useRef<HTMLElement>(null);
  const sliderRef = useRef<HTMLSpanElement>(null);
  const capsuleRef = useRef<HTMLSpanElement>(null);
  const drag = useRef<Drag | null>(null);
  const motion = useRef<{ push: (delta: number, overshoot?: number) => void; refresh: () => void }>();
  const floatTimer = useRef<number>();

  useLayoutEffect(() => {
    const panel = document.getElementById(panelId)!;
    const host = panel.parentElement;
    const dock = dockRef.current!;
    const stage = panel.closest(".view-stage");
    let frame = 0;

    function positionDock() {
      const bounds = panel.getBoundingClientRect();
      dock.style.left = `${bounds.left + bounds.width / 2}px`;
      dock.style.setProperty("--panel-bottom", `${bounds.bottom}px`);
    }

    // ResizeObserver does not report the stage's entrance transform or host layout transitions.
    function followMotion() {
      frame = 0;
      positionDock();
      const stageMoving = stage?.getAnimations().some((animation) => animation.playState === "running");
      const hostMoving = host?.getAnimations().some((animation) => animation.playState === "running");
      if (stageMoving || hostMoving) {
        frame = requestAnimationFrame(followMotion);
      }
    }

    function scheduleFollow() {
      if (!frame) frame = requestAnimationFrame(followMotion);
    }

    followMotion();
    const observer = new ResizeObserver(positionDock);
    observer.observe(panel);
    host?.addEventListener("transitionrun", scheduleFollow);
    window.addEventListener("resize", positionDock);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      host?.removeEventListener("transitionrun", scheduleFollow);
      window.removeEventListener("resize", positionDock);
    };
  }, [panelId, hidden]);

  useLayoutEffect(() => {
    const dock = dockRef.current!;
    const slider = sliderRef.current!;
    const paint = createAccentPainter(dock, capsuleRef.current!);
    const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
    const spring = createJelly(slider, reducedMotion);
    let frame = 0;

    function tick(now: number) {
      frame = 0;
      const moving = spring.tick(now);
      paint();
      if (moving || slider.getAnimations({ subtree: true }).some((animation) => animation.playState === "running")) refresh();
    }
    function refresh() {
      if (!frame) frame = requestAnimationFrame(tick);
    }
    motion.current = {
      push(delta, overshoot) {
        spring.push(delta, overshoot);
        refresh();
      },
      refresh
    };
    reducedMotion.addEventListener("change", refresh);
    slider.addEventListener("transitionrun", refresh);
    slider.addEventListener("transitionend", refresh);
    slider.addEventListener("transitioncancel", refresh);
    const observer = new ResizeObserver(refresh);
    observer.observe(dock);
    paint();
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      reducedMotion.removeEventListener("change", refresh);
      slider.removeEventListener("transitionrun", refresh);
      slider.removeEventListener("transitionend", refresh);
      slider.removeEventListener("transitioncancel", refresh);
      slider.style.removeProperty("transform");
      motion.current = undefined;
    };
  }, [panelId, tabs.length]);

  useLayoutEffect(() => {
    motion.current?.refresh();
  }, [index]);

  function holdGlass(duration: number) {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const dock = dockRef.current!;
    window.clearTimeout(floatTimer.current);
    dock.dataset.floating = "";
    floatTimer.current = window.setTimeout(() => {
      delete dock.dataset.floating;
      motion.current?.refresh();
    }, duration);
  }

  function moveSlider(clientX: number) {
    const current = drag.current!;
    const travel = current.slot * (tabs.length - 1);
    const rawPosition = clientX - current.origin;
    const position = Math.max(0, Math.min(travel, rawPosition));
    const delta = position - current.position;
    current.position = position;
    const progress = position / current.slot;
    current.target = Math.round(progress);
    const dock = dockRef.current!;
    dock.style.setProperty("--progress", `${progress * 100}%`);
    motion.current?.push(delta, rawPosition - position);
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
    motion.current?.push(0);
  }

  useEffect(() => {
    const dock = dockRef.current!;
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
    };
  }, [panelId, scrollSelector]);

  // The panel anchors the dock, but its scroll and clipping boundaries must not contain the shadow.
  return createPortal(
    <nav ref={dockRef} className="capsule-dock" role="tablist" aria-label={label}
      data-hidden={hidden ? "" : undefined}
      aria-hidden={hidden || undefined}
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
      <span className="capsule-dock-glint" aria-hidden="true" />
      <span className="capsule-dock-slider" ref={sliderRef} aria-hidden="true">
        <span className="capsule-dock-surface" ref={capsuleRef} />
      </span>
      {tabs.map(({ icon: Icon, label, title }, i) => (
        <button type="button" key={i} id={`${panelId}-tab-${i}`} role="tab" aria-label={title ?? label} aria-controls={panelId}
          aria-selected={index === i} tabIndex={!hidden && index === i ? 0 : -1}
          onClick={() => {
            if (drag.current || index === i) return;
            holdGlass(260);
            motion.current?.push(Math.sign(i - index) * 16);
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
          <span className="capsule-dock-tab-accent" aria-hidden="true"><Icon size={20} />{label}</span>
        </button>
      ))}
    </nav>,
    document.body
  );
}
