"use client";

import { useEffect, useRef } from "react";

import { MOVE_EASE, settleMs, Velocity } from "@/lib/touch-drag";

/** 与 use-edge-swipe 的 EDGE 相同。 */
const EDGE = 24;
const DECIDE = 8;

/**
 * 侧栏抽屉跟着手指走: 收起时从 area 的左边缘拉出, 打开时在抽屉或遮罩上往左推回去, 中途可以反悔。
 * 位移写在行内样式上, 松手后先动画到位再交还给类名。
 */
export function useDrawerDrag({
  area,
  drawer,
  scrim,
  open,
  enabled,
  onOpenChange,
}: {
  area: React.RefObject<HTMLElement | null>;
  drawer: React.RefObject<HTMLElement | null>;
  scrim: React.RefObject<HTMLElement | null>;
  open: boolean;
  enabled: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const latest = useRef(onOpenChange);
  useEffect(() => {
    latest.current = onOpenChange;
  });
  useEffect(() => {
    const panel = drawer.current;
    const shade = scrim.current;
    if (!panel || !shade || !enabled) return;
    const sources = open ? [panel, shade] : area.current ? [area.current] : [];
    let start: { x: number; y: number } | null = null;
    let active = false;
    let width = 1;
    /** 露出的宽度, 0 到 width。 */
    let shown = 0;
    let reset = 0;
    const speed = new Velocity();

    const place = (px: number, transition: string) => {
      shown = Math.min(width, Math.max(0, px));
      panel.style.transition = transition && `transform ${transition}`;
      panel.style.transform = `translateX(${shown - width}px)`;
      shade.style.transition = transition && `opacity ${transition}`;
      shade.style.opacity = String(shown / width);
    };
    const clear = () => {
      for (const el of [panel, shade]) {
        el.style.transition = "";
        el.style.transform = "";
        el.style.opacity = "";
      }
    };
    const onStart = (e: TouchEvent) => {
      const t = e.touches[0];
      if (e.touches.length !== 1 || (!open && t.clientX > EDGE)) return;
      start = { x: t.clientX, y: t.clientY };
      active = false;
      speed.reset();
    };
    const onMove = (e: TouchEvent) => {
      if (!start) return;
      const t = e.touches[0];
      const dx = t.clientX - start.x;
      const dy = t.clientY - start.y;
      if (!active) {
        if (Math.abs(dy) > DECIDE && Math.abs(dy) > Math.abs(dx)) {
          start = null;
          return;
        }
        if (open ? dx > -DECIDE : dx < DECIDE) return;
        active = true;
        width = panel.offsetWidth || 1;
        window.clearTimeout(reset);
      }
      if (e.cancelable) e.preventDefault();
      speed.add(t.clientX, e.timeStamp);
      place(open ? width + dx : dx, "none 0s");
      panel.style.transition = "none";
      shade.style.transition = "none";
    };
    const onEnd = (e: TouchEvent) => {
      const was = start && active;
      start = null;
      active = false;
      if (!was) return;
      const v = speed.value;
      const next = e.type === "touchcancel" ? open : Math.abs(v) > 0.4 ? v > 0 : shown > width / 2;
      const ms = settleMs(next ? width - shown : shown, v);
      place(next ? width : 0, `${ms}ms ${MOVE_EASE}`);
      if (next !== open) latest.current(next);
      reset = window.setTimeout(clear, ms + 20);
    };
    for (const el of sources) {
      el.addEventListener("touchstart", onStart, { passive: true });
      el.addEventListener("touchmove", onMove, { passive: false });
      el.addEventListener("touchend", onEnd);
      el.addEventListener("touchcancel", onEnd);
    }
    return () => {
      for (const el of sources) {
        el.removeEventListener("touchstart", onStart);
        el.removeEventListener("touchmove", onMove);
        el.removeEventListener("touchend", onEnd);
        el.removeEventListener("touchcancel", onEnd);
      }
    };
  }, [area, drawer, scrim, open, enabled]);
}
