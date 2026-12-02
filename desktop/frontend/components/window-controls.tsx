"use client";

import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Copy, Minus, Square, X } from "lucide-react";

import { useI18n } from "@/components/locale-provider";
import { t } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { CloseWindow } from "@/wailsjs/go/main/App";
import { WindowIsMaximised, WindowMinimise, WindowToggleMaximise } from "@/wailsjs/runtime/runtime";

const noSubscribe = () => () => {};

/**
 * 窗口顶区 (桌面壳里没有独立的系统标题栏, 见 desktop/window_frame.go):
 * - 双击各栏顶行 (.titlebar) 的空白处最大化 / 还原, 同系统标题栏;
 * - Windows 上在右上角画最小化、最大化 / 还原、关闭, 并给贴着窗口右缘的顶行打上 data-caption-end 让出宽度。
 *   哪个顶行贴着右缘随模块、编辑面板开合、窗口宽窄而变, 按实际位置算, 不靠各模块自己登记。
 * macOS 用原生红绿灯 (左侧模块栏顶上留了位置), 这里只处理双击。
 */
export function WindowControls() {
  useI18n();
  // 平台标记由 layout.tsx 首帧前的脚本打在 <html> 上, 运行中不会变; 导出的静态 HTML 里没有它 (服务端快照为 false)。
  const win = useSyncExternalStore(noSubscribe, () => document.documentElement.classList.contains("win"), () => false);
  const [maximised, setMaximised] = useState(false);
  const controls = useRef<HTMLDivElement>(null);

  useEffect(() => {
    // 只在桌面壳里: 手机壳也有 data-app-shell, 但它的 runtime 没有窗口操作, 双击顶行会抛错。
    const root = document.documentElement.classList;
    if (!document.documentElement.hasAttribute("data-app-shell") || !(root.contains("win") || root.contains("mac"))) return;
    const onDoubleClick = (e: MouseEvent) => {
      if (!(e.target instanceof Element)) return;
      if (getComputedStyle(e.target).getPropertyValue("--wails-draggable").trim() === "drag") WindowToggleMaximise();
    };
    window.addEventListener("dblclick", onDoubleClick);
    return () => window.removeEventListener("dblclick", onDoubleClick);
  }, []);

  // 点窗口按钮不算点在弹窗 / 菜单外面: Radix 在 document 上听 pointerdown 判断「点了外面」并关掉弹窗,
  // React 的事件也挂在 document 上, 组件里 stopPropagation 拦不住同一节点上的另一个监听, 所以在 window 的捕获阶段拦。
  useEffect(() => {
    if (!win) return;
    const onPointerDown = (e: PointerEvent) => {
      if (e.target instanceof Node && controls.current?.contains(e.target)) e.stopPropagation();
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    return () => window.removeEventListener("pointerdown", onPointerDown, true);
  }, [win]);

  useEffect(() => {
    if (!win) return;
    let frame = 0;
    const mark = () => {
      frame = 0;
      const right = document.documentElement.clientWidth - 1;
      for (const el of document.querySelectorAll<HTMLElement>(".titlebar")) {
        const r = el.getBoundingClientRect();
        // 只看窗口最上面那一行: 下面的面板顶行 (如写信面板盖住的区域) 碰不到窗口按钮。
        const end = r.width > 0 && r.top < 8 && r.right >= right;
        if (end !== el.hasAttribute("data-caption-end")) el.toggleAttribute("data-caption-end", end);
      }
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(mark);
    };
    const syncMaximised = () => {
      schedule();
      WindowIsMaximised().then(setMaximised).catch(() => {});
    };
    syncMaximised();
    // 模块切换、面板开合、拖动分隔线都会改 class / style, 跟着重算一次 (每帧最多一次)。
    const observer = new MutationObserver(schedule);
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["class", "style", "hidden"] });
    window.addEventListener("resize", syncMaximised);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", syncMaximised);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [win]);

  if (!win) return null;
  const button = "text-muted-foreground flex h-10 w-[46px] items-center justify-center transition-colors focus-visible:outline-none";
  return (
    <div
      ref={controls}
      // 盖在弹窗遮罩之上照样能点 (Radix 弹窗会给 body 设 pointer-events:none)。
      className="pointer-events-auto fixed top-0 right-0 z-[60] flex [--wails-draggable:no-drag]"
      // 按下不抢焦点: 写信时点一下最小化, 回来光标还在编辑器里。
      onMouseDown={(e) => e.preventDefault()}
    >
      <button type="button" className={cn(button, "hover:bg-muted hover:text-foreground")} aria-label={t("最小化")} title={t("最小化")} onClick={() => WindowMinimise()}>
        <Minus className="size-4" strokeWidth={1.5} />
      </button>
      <button
        type="button"
        className={cn(button, "hover:bg-muted hover:text-foreground")}
        aria-label={maximised ? t("向下还原") : t("最大化")}
        title={maximised ? t("向下还原") : t("最大化")}
        onClick={() => WindowToggleMaximise()}
      >
        {maximised ? <Copy className="size-3.5 -scale-x-100" strokeWidth={1.5} /> : <Square className="size-3.5" strokeWidth={1.5} />}
      </button>
      <button type="button" className={cn(button, "hover:bg-destructive hover:text-white")} aria-label={t("关闭")} title={t("关闭")} onClick={() => void CloseWindow()}>
        <X className="size-4" strokeWidth={1.5} />
      </button>
    </div>
  );
}
