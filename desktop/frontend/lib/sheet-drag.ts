import { MOVE_EASE, settleMs, Velocity } from "@/lib/touch-drag";

/** 手机上贴底的菜单 (globals.css 把下拉、右键、选择框菜单排成贴底弹层)。弹窗自己处理拖动, 见 ui/dialog.tsx。 */
const SHEETS = ["dropdown-menu-content", "dropdown-menu-sub-content", "context-menu-content", "context-menu-sub-content", "select-content"]
  .map((s) => `[data-slot="${s}"]`)
  .join(",");

/**
 * 按住贴底菜单往下拖可以关闭, 与系统的底部弹层一致: 内容在顶部时才接管, 否则是滚动菜单。
 * 菜单由 Radix 经 portal 渲染、随开随关, 所以监听挂在 document 上而不是每个菜单组件里。
 */
export function installSheetDrag(): () => void {
  let sheet: HTMLElement | null = null;
  let start = { x: 0, y: 0 };
  let dy = 0;
  let dragging = false;
  const speed = new Velocity();

  const onMove = (e: TouchEvent) => {
    if (!sheet) return;
    const t = e.touches[0];
    dy = t.clientY - start.y;
    if (!dragging) {
      if (Math.abs(t.clientX - start.x) > Math.abs(dy) && Math.abs(t.clientX - start.x) > 8) return stop();
      if (dy < 0) return stop();
      if (e.cancelable) e.preventDefault();
      if (dy < 6) return;
      dragging = true;
    }
    if (e.cancelable) e.preventDefault();
    speed.add(t.clientY, e.timeStamp);
    // 入场动画没放完时它的 transform 会盖过这里写的。
    sheet.style.animation = "none";
    sheet.style.transition = "none";
    sheet.style.transform = `translateY(${Math.max(0, dy)}px)`;
  };
  const onEnd = (e: TouchEvent) => {
    const el = sheet;
    const was = dragging;
    stop();
    if (!el || !was) return;
    const v = speed.value;
    const done = e.type !== "touchcancel" && (dy > el.offsetHeight / 3 || (dy > 24 && v > 0.5));
    const ms = settleMs(done ? el.offsetHeight - dy : dy, v);
    el.style.transition = `transform ${ms}ms ${MOVE_EASE}`;
    el.style.transform = done ? "translateY(100%)" : "";
    if (!done) return;
    window.setTimeout(() => {
      // 已经拖走了: 不再放一遍退场动画。Radix 在 document 上听 Escape, 二级菜单只关自己那层。
      el.style.visibility = "hidden";
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    }, ms);
  };
  function stop() {
    sheet = null;
    dragging = false;
    document.removeEventListener("touchmove", onMove);
    document.removeEventListener("touchend", onEnd);
    document.removeEventListener("touchcancel", onEnd);
  }
  const onStart = (e: TouchEvent) => {
    stop();
    if (e.touches.length !== 1 || !window.matchMedia("(max-width: 767px)").matches) return;
    const target = e.target instanceof Element ? e.target : null;
    const el = target?.closest<HTMLElement>(SHEETS);
    if (!el || target?.closest("input, textarea")) return;
    for (let n: Element | null = target; n; n = n.parentElement) {
      if (n.scrollTop > 0) return;
      if (n === el) break;
    }
    sheet = el;
    dy = 0;
    start = { x: e.touches[0].clientX, y: e.touches[0].clientY };
    speed.reset();
    // touchmove 要能拦下才不会带着菜单滚动, 只在按住菜单期间挂, 平时不影响页面滚动的流畅。
    document.addEventListener("touchmove", onMove, { passive: false });
    document.addEventListener("touchend", onEnd);
    document.addEventListener("touchcancel", onEnd);
  };
  document.addEventListener("touchstart", onStart, { passive: true });
  return () => {
    stop();
    document.removeEventListener("touchstart", onStart);
  };
}
