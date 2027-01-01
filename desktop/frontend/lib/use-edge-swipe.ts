"use client";

import { useEffect, useRef, useState } from "react";

import { useBackAction } from "@/lib/native-back";
import { MOVE_EASE, settleMs, Velocity } from "@/lib/touch-drag";

/**
 * 从屏幕左边缘向右拖的手势, 对应 iOS 的"侧滑返回"。
 *
 * 系统自带的侧滑返回只认 WebView 的浏览历史, 本程序是单页应用, 切栏不产生历史, 所以自己识别。
 * 也不能改用 history.pushState 去触发系统手势: Next 的路由会接管 popstate, 遇到不认识的历史记录会整页刷新。
 *
 * 页面跟着手指平移。松手时正往右甩, 或拖过一半宽度, 才算数; 往回甩就弹回。剩下的路程按松手的速度走完。
 * 竖向滑动先于横向超过阈值时让给页面滚动。
 *
 * 邮件正文在沙箱 iframe 里, iframe 内的触摸不会传到这里: 起手点要落在正文以外 (左边缘留白、工具栏)。
 *
 * 同时登记为 Android 返回键的动作 (见 native-back.ts)。拉出侧栏的手势另见 use-drawer-drag.ts。
 * under 是返回后要露出的那一层 (列表): 拖动时把它显示在下面并跟着做视差位移, 同 iOS 的交互式返回。
 */
const EDGE = 24;
const DECIDE = 10;

/** 下面一层起始时向左错开的比例 (iOS 约三成)。 */
const PARALLAX = 0.3;

export function useEdgeSwipe(onSwipe: (() => void) | null, under?: HTMLElement | null) {
  const [el, setEl] = useState<HTMLElement | null>(null);
  const latest = useRef(onSwipe);
  useEffect(() => {
    latest.current = onSwipe;
  });
  const enabled = !!onSwipe;
  useBackAction(onSwipe, el);

  useEffect(() => {
    if (!el || !enabled) return;
    let start: { x: number; y: number } | null = null;
    let horizontal = false;
    let dx = 0;
    const speed = new Velocity();

    const move = (x: number, ms: number) => {
      el.style.transition = ms ? `transform ${ms}ms ${MOVE_EASE}` : "none";
      el.style.transform = x > 0 ? `translateX(${x}px)` : "";
      if (!under) return;
      if (x > 0 || ms) {
        const w = el.clientWidth || 1;
        under.style.display = "flex";
        under.style.transition = el.style.transition;
        under.style.transform = `translateX(${-PARALLAX * (w - Math.min(x, w))}px)`;
      }
    };
    const releaseUnder = () => {
      if (!under) return;
      under.style.display = "";
      under.style.transition = "";
      under.style.transform = "";
    };

    const onStart = (e: TouchEvent) => {
      const t = e.touches[0];
      if (e.touches.length !== 1 || t.clientX > EDGE) return;
      start = { x: t.clientX, y: t.clientY };
      horizontal = false;
      dx = 0;
      speed.reset();
    };
    const onMove = (e: TouchEvent) => {
      if (!start) return;
      const t = e.touches[0];
      dx = t.clientX - start.x;
      const dy = t.clientY - start.y;
      if (!horizontal) {
        if (Math.abs(dy) > DECIDE && Math.abs(dy) > Math.abs(dx)) {
          start = null;
          return;
        }
        if (dx < DECIDE) return;
        horizontal = true;
      }
      // 已判定为横向: 不让页面跟着滚动或触发文字选择。
      if (e.cancelable) e.preventDefault();
      speed.add(t.clientX, e.timeStamp);
      move(Math.max(0, dx), 0);
    };
    const onEnd = () => {
      if (!start) return;
      const v = speed.value;
      const done = horizontal && (Math.abs(v) > 0.3 ? v > 0 : dx > el.clientWidth / 2);
      start = null;
      if (!horizontal) return;
      const ms = settleMs(done ? el.clientWidth - dx : dx, v);
      if (!done) {
        move(0, ms);
        window.setTimeout(releaseUnder, ms);
        return;
      }
      move(el.clientWidth, ms);
      window.setTimeout(() => {
        // 已经划走了, 切栏时不再放一遍退出动画 (见 pane-layout 的转场)。
        el.dataset.swipedAway = "1";
        latest.current?.();
        // 页面已切走 (隐藏), 复位留给下次显示。
        el.style.transition = "none";
        el.style.transform = "";
        releaseUnder();
      }, ms);
    };
    const onCancel = () => {
      if (start && horizontal) {
        move(0, 180);
        window.setTimeout(releaseUnder, 180);
      }
      start = null;
    };

    el.addEventListener("touchstart", onStart, { passive: true });
    el.addEventListener("touchmove", onMove, { passive: false });
    el.addEventListener("touchend", onEnd);
    el.addEventListener("touchcancel", onCancel);
    return () => {
      el.removeEventListener("touchstart", onStart);
      el.removeEventListener("touchmove", onMove);
      el.removeEventListener("touchend", onEnd);
      el.removeEventListener("touchcancel", onCancel);
    };
  }, [el, enabled, under]);

  return setEl;
}
