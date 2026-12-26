"use client";

import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Copy, Minus, Square, X } from "lucide-react";

import { useI18n } from "@/components/locale-provider";
import { t } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { WINDOW_CLOSE_EVENT } from "@/lib/popout";
import { CloseWindow } from "@/wailsjs/go/main/App";
import { WindowIsFullscreen, WindowIsMaximised, WindowMinimise, WindowToggleMaximise } from "@/wailsjs/runtime/runtime";

const noSubscribe = () => () => {};

/** 三个按钮各 46px, 与 globals.css 的 --caption-width 一致。 */
const CAPTION_WIDTH = 138;

/** 贴着窗口右缘的那个顶行: 窗口按钮按它的高度画, 它有下边框时按钮下面也画一段。 */
type CaptionRow = { height: number; border: boolean };

/**
 * 窗口顶区 (桌面壳里没有独立的系统标题栏, 见 desktop/src-tauri/src/window.rs):
 * - 双击各栏顶行 (.titlebar) 的空白处最大化 / 还原, 同系统标题栏;
 * - Windows 上在右上角画最小化、最大化 / 还原、关闭, 并给贴着窗口右缘的顶行打上 data-caption-end 让出宽度。
 *   哪个顶行贴着右缘随模块、编辑面板开合、窗口宽窄而变, 按实际位置算, 不靠各模块自己登记。
 * macOS 用原生红绿灯 (左侧模块栏顶上留了位置), 这里只处理双击, 并在全屏时给 <html> 挂 fullscreen 取消让位。
 */
export function WindowControls() {
  useI18n();
  // 平台标记由 layout.tsx 首帧前的脚本打在 <html> 上, 运行中不会变; 导出的静态 HTML 里没有它 (服务端快照为 false)。
  const win = useSyncExternalStore(noSubscribe, () => document.documentElement.classList.contains("win"), () => false);
  const [maximised, setMaximised] = useState(false);
  const [row, setRow] = useState<CaptionRow | null>(null);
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

  useEffect(() => {
    const root = document.documentElement.classList;
    if (!root.contains("desktop") || !root.contains("mac")) return;
    let settle = 0;
    const sync = () => {
      WindowIsFullscreen()
        .then((full) => root.toggle("fullscreen", full))
        .catch(() => {});
    };
    // 进出全屏有动画, 最后一次 resize 时状态可能还没变, 停下后再问一次。
    const onResize = () => {
      sync();
      window.clearTimeout(settle);
      settle = window.setTimeout(sync, 800);
    };
    onResize();
    window.addEventListener("resize", onResize);
    return () => {
      window.clearTimeout(settle);
      window.removeEventListener("resize", onResize);
    };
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
      let row: CaptionRow | null = null;
      for (const el of document.querySelectorAll<HTMLElement>(".titlebar")) {
        const r = el.getBoundingClientRect();
        // 已经让出位置的那一行右缘离窗口边还差按钮宽度 (globals.css 的外边距), 算回去再比, 否则会来回切换。
        const reserved = el.hasAttribute("data-caption-end") ? CAPTION_WIDTH : 0;
        // 只看窗口最上面那一行: 下面的面板顶行 (如写信面板盖住的区域) 碰不到窗口按钮。
        const end = r.width > 0 && r.top < 8 && r.right + reserved >= right;
        if (end !== el.hasAttribute("data-caption-end")) el.toggleAttribute("data-caption-end", end);
        if (end) row = { height: Math.round(r.height), border: parseFloat(getComputedStyle(el).borderBottomWidth) > 0 };
      }
      setRow((prev) => (prev?.height === row?.height && prev?.border === row?.border ? prev : row));
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(mark);
    };
    const syncMaximised = () => {
      schedule();
      WindowIsMaximised()
        .then((max) => {
          setMaximised(max);
          // 最大化后不能拖边改大小, 壳却照样在边缘换成调整大小的光标, 这里关掉, 还原后再打开。
          const flags = (window as unknown as { wails?: { flags?: { enableResize?: boolean } } }).wails?.flags;
          if (flags) flags.enableResize = !max;
        })
        .catch(() => {});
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
  return (
    <>
      {!maximised && <ResizeEdges />}
      <CaptionButtons controls={controls} row={row} maximised={maximised} />
    </>
  );
}

/**
 * 无边框窗口靠壳在网页里听 mousemove 判断是否到了窗口边缘 (6px 内) 再交给系统调整大小。
 * 邮件正文是沙箱 iframe, 一直铺到窗口右缘, 鼠标在它上面时外层收不到 mousemove, 右边就拖不动了。
 * 四条边各盖一条透明细条在内容之上, 让边缘的鼠标事件总落在外层页面。
 */
function ResizeEdges() {
  const edge = "pointer-events-auto fixed z-[55]";
  return (
    <>
      <div aria-hidden className={cn(edge, "inset-x-0 top-0 h-[5px]")} />
      <div aria-hidden className={cn(edge, "inset-x-0 bottom-0 h-[5px]")} />
      <div aria-hidden className={cn(edge, "inset-y-0 left-0 w-[5px]")} />
      <div aria-hidden className={cn(edge, "inset-y-0 right-0 w-[5px]")} />
    </>
  );
}

/** 先问页面 (写信窗口要先存草稿, 见 lib/popout.ts), 没人拦下就关。 */
function closeWindow() {
  if (window.dispatchEvent(new Event(WINDOW_CLOSE_EVENT, { cancelable: true }))) void CloseWindow();
}

function CaptionButtons({
  controls,
  row,
  maximised,
}: {
  controls: React.RefObject<HTMLDivElement | null>;
  row: CaptionRow | null;
  maximised: boolean;
}) {
  useI18n();
  const button = "text-muted-foreground flex h-full w-[46px] items-center justify-center transition-colors focus-visible:outline-none";
  return (
    <div
      ref={controls}
      // 盖在弹窗遮罩之上照样能点 (Radix 弹窗会给 body 设 pointer-events:none)。
      // 高度跟右上角那一行走, 那一行有下边框时把分隔线接到窗口右缘 (它让出的这段没有边框)。
      className={cn(
        "border-border pointer-events-auto fixed top-0 right-0 z-[60] flex [--wails-draggable:no-drag]",
        row?.border && "border-b",
      )}
      style={{ height: row ? row.height : 40 }}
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
      <button type="button" className={cn(button, "hover:bg-destructive hover:text-white")} aria-label={t("关闭")} title={t("关闭")} onClick={closeWindow}>
        <X className="size-4" strokeWidth={1.5} />
      </button>
    </div>
  );
}
