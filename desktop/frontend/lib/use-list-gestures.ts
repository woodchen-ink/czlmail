"use client";

import { haptic } from "@/lib/haptics";
import { useCallback, useEffect, useRef, useState } from "react";

/** 左边缘留给拉出侧栏 (lib/use-edge-swipe.ts 的 EDGE)。 */
const EDGE = 24;
const DECIDE = 10;
const LONG_PRESS_MS = 420;
/** 下拉: 手指走两像素列表走一像素, 拉过 PULL_READY 松手就刷新, 刷新时停在 PULL_HOLD。 */
const PULL_MAX = 96;
const PULL_READY = 60;
const PULL_HOLD = 52;
/** 右滑过这个距离松手才算数。 */
const LEADING_READY = 84;
const SNAP = "transform 200ms cubic-bezier(0.2, 0.8, 0.2, 1)";

export type SwipeSide = "leading" | "trailing";

interface Options {
  /** 滚动容器; 里面可横滑的行带 data-swipe-row (值是行的键)。 */
  scroller: HTMLElement | null;
  /** 下拉指示, 透明度与旋转跟着手指。 */
  indicator: React.RefObject<HTMLElement | null>;
  /** 多选时只滚动与点选, 不横滑。 */
  swipeable: boolean;
  /** 左滑露出的按钮总宽。 */
  trailingWidth: number;
  onLongPress: (key: string) => void;
  /** 右滑到位后松手。 */
  onLeading: (key: string) => void;
  onRefresh: () => Promise<unknown>;
}

/**
 * 手机邮件列表的触摸手势: 长按进多选、左滑露出按钮、右滑切换已读、顶部下拉刷新。
 *
 * 合在一个状态机里, 一次触摸只认一种: 分成几个监听时长按会在横滑途中触发, 下拉与横滑会互相抢。
 * 每个手势都有看得见的等价操作 (列表右上的「更多」、阅读页的按钮)。
 *
 * 位移直接写在元素样式上, 不经 React 重渲染; 露出的是哪一行、哪一侧才进 state。
 */
export function useListGestures(options: Options) {
  const { scroller, indicator } = options;
  const latest = useRef(options);
  useEffect(() => {
    latest.current = options;
  });
  const [swiped, setSwiped] = useState<{ key: string; side: SwipeSide } | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const busy = useRef(false);
  /** 左滑后停在打开状态的行。 */
  const open = useRef<HTMLElement | null>(null);
  /** 这次触摸已经当手势用掉, 随后的 click 不算点开。 */
  const consumed = useRef(false);

  const settle = useCallback((row: HTMLElement, x: number) => {
    row.style.transition = SNAP;
    row.style.transform = x ? `translateX(${x}px)` : "";
  }, []);

  const close = useCallback(() => {
    const row = open.current;
    if (!row) return;
    open.current = null;
    settle(row, 0);
    window.setTimeout(() => {
      if (!open.current) setSwiped(null);
    }, 200);
  }, [settle]);

  useEffect(() => {
    if (!scroller) return;
    let start: { x: number; y: number; row: HTMLElement | null; top: boolean } | null = null;
    let mode: "" | "scroll" | "pull" | SwipeSide = "";
    let moved = 0;
    let timer = 0;

    const drag = (y: number, animate: boolean) => {
      scroller.style.transition = animate ? SNAP : "none";
      scroller.style.transform = y > 0 ? `translateY(${y}px)` : "";
      const el = indicator.current;
      if (el) {
        el.style.opacity = String(Math.min(1, y / PULL_READY));
        el.style.rotate = `${Math.round((y / PULL_READY) * 180)}deg`;
      }
    };

    const onStart = (e: TouchEvent) => {
      window.clearTimeout(timer);
      consumed.current = false;
      if (e.touches.length !== 1) {
        start = null;
        return;
      }
      const t = e.touches[0];
      const target = e.target instanceof Element ? e.target : null;
      if (open.current && !target?.closest("[data-swipe-action]")) {
        // 有一行开着时, 点别处只是收起它。
        close();
        consumed.current = true;
        start = null;
        return;
      }
      const row = target?.closest<HTMLElement>("[data-swipe-row]") ?? null;
      start = { x: t.clientX, y: t.clientY, row, top: scroller.scrollTop <= 0 && !busy.current };
      mode = "";
      moved = 0;
      if (row && latest.current.swipeable && !target?.closest("button")) {
        timer = window.setTimeout(() => {
          start = null;
          consumed.current = true;
          haptic("medium");
          latest.current.onLongPress(row.dataset.swipeRow ?? "");
        }, LONG_PRESS_MS);
      }
    };

    const onMove = (e: TouchEvent) => {
      if (!start) return;
      const t = e.touches[0];
      const dx = t.clientX - start.x;
      const dy = t.clientY - start.y;
      const { row, top } = start;
      if (!mode) {
        // 到顶后往下拉: 第一下就拦住, 否则 WebView 已经开始自己的回弹, 之后拦不住。
        if (top && dy > 0 && dy > Math.abs(dx) && e.cancelable) e.preventDefault();
        if (Math.abs(dx) < DECIDE && Math.abs(dy) < DECIDE) return;
        window.clearTimeout(timer);
        if (Math.abs(dy) >= Math.abs(dx)) mode = top && dy > 0 ? "pull" : "scroll";
        else if (row && latest.current.swipeable && start.x > EDGE) {
          mode = dx > 0 ? "leading" : "trailing";
          setSwiped({ key: row.dataset.swipeRow ?? "", side: mode });
        } else mode = "scroll";
      }
      if (mode === "scroll") return;
      if (e.cancelable) e.preventDefault();
      consumed.current = true;
      if (mode === "pull") {
        const before = moved;
        moved = Math.min(PULL_MAX, Math.max(0, dy) / 2);
        if (before < PULL_READY && moved >= PULL_READY) haptic();
        drag(moved, false);
        return;
      }
      if (!row) return;
      const limit = mode === "leading" ? LEADING_READY : latest.current.trailingWidth;
      const x = mode === "leading" ? Math.max(0, dx) : Math.max(0, -dx);
      // 过了该停的位置再拖有阻力。
      const before = moved;
      moved = x > limit ? limit + (x - limit) / 4 : x;
      if (mode === "leading" && before < LEADING_READY && moved >= LEADING_READY) haptic();
      row.style.transition = "none";
      row.style.transform = `translateX(${mode === "leading" ? moved : -moved}px)`;
    };

    const onEnd = (e: TouchEvent) => {
      window.clearTimeout(timer);
      const cancelled = e.type === "touchcancel";
      const row = start?.row;
      start = null;
      if (mode === "pull") {
        if (cancelled || moved < PULL_READY) {
          drag(0, true);
        } else {
          busy.current = true;
          setRefreshing(true);
          drag(PULL_HOLD, true);
          // 结果很快就回来时也停一下, 看得出刷新过。
          void Promise.allSettled([latest.current.onRefresh(), new Promise((r) => window.setTimeout(r, 500))]).then(() => {
            busy.current = false;
            setRefreshing(false);
            drag(0, true);
          });
        }
      } else if (mode === "trailing" && row) {
        const width = latest.current.trailingWidth;
        open.current = row;
        if (!cancelled && moved > width / 2) settle(row, -width);
        else close();
      } else if (mode === "leading" && row) {
        open.current = row;
        close();
        if (!cancelled && moved >= LEADING_READY) latest.current.onLeading(row.dataset.swipeRow ?? "");
      }
      mode = "";
    };

    scroller.addEventListener("touchstart", onStart, { passive: true });
    scroller.addEventListener("touchmove", onMove, { passive: false });
    scroller.addEventListener("touchend", onEnd);
    scroller.addEventListener("touchcancel", onEnd);
    return () => {
      window.clearTimeout(timer);
      scroller.removeEventListener("touchstart", onStart);
      scroller.removeEventListener("touchmove", onMove);
      scroller.removeEventListener("touchend", onEnd);
      scroller.removeEventListener("touchcancel", onEnd);
    };
  }, [scroller, indicator, close, settle]);

  /** 点击处理开头调用: 为真时这次点击属于刚才的手势。 */
  const takeConsumed = useCallback(() => {
    const was = consumed.current;
    consumed.current = false;
    return was;
  }, []);

  return { swiped, refreshing, close, takeConsumed };
}
