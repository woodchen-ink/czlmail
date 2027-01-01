"use client";

import { Component, useCallback, useLayoutEffect, useRef, useState } from "react";

import { FULL_PAGE, MobilePaneNavContext } from "@/components/pane-layout";
import { useBackAction } from "@/lib/native-back";
import { MOVE_EASE, MOVE_MS, reducedMotion } from "@/lib/touch-drag";
import { useEdgeSwipe } from "@/lib/use-edge-swipe";
import { cn } from "@/lib/utils";

/**
 * 手机上的一整页, 有进出动画。right: 下一级页面, 从右推入, 左缘侧滑返回;
 * up: 写信、新建日程这类单独的任务, 从底部升起, 不响应侧滑 (免得写到一半误触)。
 *
 * open 变为 false 时内容立即卸载 (或隐藏), 退场的是它的一份静态副本: 让写信面板多活几百毫秒
 * 会让自动保存在丢弃之后又存一份草稿。
 */
export function MobilePage({
  open,
  from = "right",
  onBack,
  keepMounted = false,
  className,
  children,
}: {
  open: boolean;
  from?: "right" | "up";
  onBack: () => void;
  /** 关闭时只隐藏, 保留滚动位置与内部状态。 */
  keepMounted?: boolean;
  className?: string;
  children: React.ReactNode;
}) {
  const node = useRef<HTMLDivElement | null>(null);
  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const up = from === "up";
  const swipe = useEdgeSwipe(open && !up ? onBack : null);
  useBackAction(open && up ? onBack : null, el);
  const ref = useCallback(
    (n: HTMLDivElement | null) => {
      node.current = n;
      setEl(n);
      swipe(n);
    },
    [swipe],
  );
  // 首次挂载就开着的 (切回模块、启动时恢复) 不放进场动画。
  const wasOpen = useRef(open);
  useLayoutEffect(() => {
    const entering = open && !wasOpen.current;
    wasOpen.current = open;
    if (!entering || !node.current || reducedMotion()) return;
    node.current.animate([{ transform: up ? "translateY(100%)" : "translateX(100%)" }, { transform: "none" }], {
      duration: MOVE_MS,
      easing: MOVE_EASE,
    });
  }, [open, up]);
  return (
    <MobilePaneNavContext.Provider value={{ back: onBack, openSidebar: null }}>
      <ExitCopy open={open} node={node} transform={up ? "translateY(100%)" : "translateX(100%)"} />
      {(open || keepMounted) && (
        <div ref={ref} className={cn(FULL_PAGE, "bg-background flex flex-col shadow-lg", className, !open && "hidden")}>
          {children}
        </div>
      )}
    </MobilePaneNavContext.Provider>
  );
}

/** 关闭前一刻给页面留一份静态副本, 由它放退场动画。只有类组件能在 DOM 更新之前取到旧内容。 */
class ExitCopy extends Component<{ open: boolean; node: React.RefObject<HTMLElement | null>; transform: string }> {
  host: HTMLDivElement | null = null;

  getSnapshotBeforeUpdate(prev: { open: boolean }): HTMLElement | null {
    const el = this.props.node.current;
    if (!prev.open || this.props.open || !el) return null;
    // 跟着手指划走的不再放一遍 (见 use-edge-swipe)。
    if (el.dataset.swipedAway === "1") {
      delete el.dataset.swipedAway;
      return null;
    }
    if (reducedMotion() || el.getClientRects().length === 0) return null;
    return freeze(el);
  }

  componentDidUpdate(_: unknown, __: unknown, copy: HTMLElement | null) {
    if (!copy || !this.host) return;
    this.host.append(copy);
    restoreScroll(copy);
    const done = () => copy.remove();
    const anim = copy.animate([{ transform: "none" }, { transform: this.props.transform }], { duration: 260, easing: "cubic-bezier(0.4, 0, 0.8, 0.6)" });
    anim.onfinish = done;
    anim.oncancel = done;
  }

  render() {
    return (
      <div
        ref={(n) => {
          this.host = n;
        }}
        aria-hidden
        inert
        className="contents"
      />
    );
  }
}

function freeze(el: HTMLElement): HTMLElement {
  const copy = el.cloneNode(true) as HTMLElement;
  const from = el.querySelectorAll<HTMLElement>("*");
  const to = copy.querySelectorAll<HTMLElement>("*");
  from.forEach((n, i) => {
    if (n.scrollTop > 0) to[i].dataset.scrollTop = String(n.scrollTop);
    if (n instanceof HTMLTextAreaElement) (to[i] as HTMLTextAreaElement).value = n.value;
  });
  // 副本里的 id 会与马上重新打开的页面重复, 影响 label 与 aria 的对应。
  to.forEach((n) => n.removeAttribute("id"));
  copy.style.pointerEvents = "none";
  return copy;
}

function restoreScroll(copy: HTMLElement) {
  copy.querySelectorAll<HTMLElement>("[data-scroll-top]").forEach((n) => {
    n.scrollTop = Number(n.dataset.scrollTop);
  });
}
