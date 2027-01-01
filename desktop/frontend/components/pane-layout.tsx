"use client";

import { createContext, useCallback, useContext, useLayoutEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Menu } from "lucide-react";
import { usePanelRef, type LayoutChangedMeta } from "react-resizable-panels";

import { useI18n } from "@/components/locale-provider";
import { Button } from "@/components/ui/button";
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from "@/components/ui/resizable";
import { t } from "@/lib/i18n";
import { useCompact } from "@/lib/use-compact";
import { useBackAction } from "@/lib/native-back";
import { useEdgeSwipe } from "@/lib/use-edge-swipe";
import { useDrawerDrag } from "@/lib/use-drawer-drag";
import { MOVE_EASE, MOVE_MS, reducedMotion } from "@/lib/touch-drag";
import { cn } from "@/lib/utils";

/** 铺满屏幕的一页: 盖住底部模块栏与状态栏, 键盘弹起时缩到键盘上方。推入的详情栏与 MobilePage 共用。 */
export const FULL_PAGE =
  "fixed inset-x-0 top-0 bottom-[var(--keyboard-inset,0px)] z-30 pt-[env(safe-area-inset-top)]";

/** 窄屏下当前显示的那一栏。 */
export type MobilePane = "sidebar" | "list" | "detail";

interface Props {
  /** 布局记忆的键，各模块互不影响。 */
  id: string;
  sidebar?: React.ReactNode;
  list?: React.ReactNode;
  detail: React.ReactNode;
  /** 专注阅读等场景下隐藏侧栏与列表。 */
  collapsed?: boolean;
  sidebarWidth?: number;
  listWidth?: number;
  /**
   * 窄屏下显示哪一栏。模块知道"点了一项就该看详情"时传入并在 onMobilePaneChange 里接住返回;
   * 不传时由本组件自己记, 顶部给出在各栏之间切换的按钮。
   */
  mobilePane?: MobilePane;
  onMobilePaneChange?: (pane: MobilePane) => void;
  /**
   * 窄屏下「返回」「菜单」按钮由模块自己放进工具栏 (经 useMobilePaneNav 取到), 本组件不再单起一行顶栏。
   * 省下一行高度, 按钮也和其它操作并排。
   */
  ownMobileNav?: boolean;
  /** 窄屏下列表那一级的顶栏标题与右侧操作 (不用 ownMobileNav 时)。 */
  mobileTitle?: string;
  mobileActions?: React.ReactNode;
  /**
   * 盖在侧栏与列表上的一层 (写回复时的原邮件), 右边界对齐详情栏。下面两栏照常挂载, 关掉后原样回来;
   * 列表与详情之间的分隔线露在外面, 照样能拖。只在多栏布局且没收起时显示, 窄屏不显示。
   */
  overlay?: React.ReactNode;
}

/** 窄屏下给模块工具栏用的导航动作; 宽屏 (多栏) 时为 null, 工具栏照旧不显示这两个按钮。 */
export interface MobilePaneNav {
  /** 回上一级 (详情 → 列表); 当前不在详情时为 null。 */
  back: (() => void) | null;
  /** 拉出侧栏抽屉; 没有侧栏或不在列表时为 null。 */
  openSidebar: (() => void) | null;
}

export const MobilePaneNavContext = createContext<MobilePaneNav | null>(null);

export function useMobilePaneNav(): MobilePaneNav | null {
  return useContext(MobilePaneNavContext);
}

/** localStorage 在隐私窗口等环境下可能抛错，读写失败时只是不记忆布局。 */
const storage = {
  getItem(key: string) {
    try {
      return localStorage.getItem(key);
    } catch {
      return null;
    }
  },
  setItem(key: string, value: string) {
    try {
      localStorage.setItem(key, value);
    } catch {
      // 忽略
    }
  },
  removeItem(key: string) {
    try {
      localStorage.removeItem(key);
    } catch {
      // 忽略
    }
  },
};

function legacyLayoutKey(id: string, panelIds: string[]) {
  return `czlmail.layout.${id}:${panelIds.join(":")}`;
}

/** 侧栏与列表记住的宽度 (像素)。详情栏没有自己的宽度, 占剩下的部分。 */
type PaneWidths = { sidebar?: number; list?: number };

function readWidths(key: string): PaneWidths | null {
  const raw = storage.getItem(key);
  if (!raw) return null;
  try {
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== "object") return null;
    const out: PaneWidths = {};
    for (const pane of ["sidebar", "list"] as const) {
      const px = (value as Record<string, unknown>)[pane];
      if (typeof px === "number" && Number.isFinite(px) && px > 0) out[pane] = Math.round(px);
    }
    return out.sidebar === undefined && out.list === undefined ? null : out;
  } catch {
    return null;
  }
}

/**
 * 旧版本按百分比存的布局 (react-resizable-panels 的 useDefaultLayout, 键为 `czlmail.layout.<模块>:<各栏 id>`)。
 * 只在还没有像素宽度时读一次, 让升级后的第一次启动仍是用户调好的样子, 随后即改存像素并删掉旧记录。
 */
function readLegacyLayout(id: string, panelIds: string[]): Record<string, number> | undefined {
  const raw = storage.getItem(legacyLayoutKey(id, panelIds));
  if (!raw) return undefined;
  try {
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== "object") return undefined;
    const entries = Object.entries(value as Record<string, unknown>);
    if (entries.length !== panelIds.length || !entries.every(([, v]) => typeof v === "number")) return undefined;
    return value as Record<string, number>;
  } catch {
    return undefined;
  }
}

/**
 * 侧栏 / 列表 / 详情三栏，分隔线可拖动，宽度按模块记忆。
 *
 * 侧栏与列表按像素保持宽度（preserve-pixel-size）：拉伸窗口时只有详情栏变宽，
 * 否则侧栏会跟着窗口按比例变胖。
 *
 * 记忆也按像素：存百分比的话，下次启动窗口大小一变 (先以默认大小创建再最大化、换了显示器)，
 * 侧栏与列表就按比例变宽变窄，拖好的宽度每次启动都在漂。
 * 只记用户亲手拖出来的宽度：窗口缩小时库为了给详情栏腾地方会临时压窄侧栏，那不算数。
 */
export function PaneLayout(props: Props) {
  const compact = useCompact();
  return compact ? <CompactPanes {...props} /> : <WidePanes {...props} />;
}

function WidePanes({
  id,
  sidebar,
  list,
  detail,
  collapsed = false,
  sidebarWidth = 256,
  listWidth = 384,
  overlay,
}: Props) {
  const panelIds = collapsed
    ? ["detail"]
    : [sidebar ? "sidebar" : "", list ? "list" : "", "detail"].filter(Boolean);

  const key = `czlmail.panes.${id}`;
  // 每次渲染都读: 专注阅读时侧栏与列表会卸载, 回来重新挂载时要拿到期间保存的宽度。
  const saved = readWidths(key);
  const legacy = saved ? undefined : readLegacyLayout(id, panelIds);

  const sidebarPanel = usePanelRef();
  const listPanel = usePanelRef();
  const frameRef = useRef<HTMLDivElement>(null);
  const detailRef = useRef<HTMLDivElement>(null);
  const overlayWidth = useOverlayWidth(frameRef, detailRef, !!overlay && !collapsed);

  const onLayoutChanged = (_layout: unknown, meta: LayoutChangedMeta) => {
    const current = readWidths(key);
    // 还没有像素记录时 (首次启动、刚从百分比升级) 也记一次当前宽度;
    // 窗口最小化时页面宽度不可信, 那时不记。
    if (!meta.isUserInteraction && (current || document.visibilityState !== "visible")) return;
    const next: PaneWidths = { ...current };
    const sidebarPx = sidebarPanel.current?.getSize().inPixels;
    const listPx = listPanel.current?.getSize().inPixels;
    if (sidebarPx) next.sidebar = Math.round(sidebarPx);
    if (listPx) next.list = Math.round(listPx);
    if (next.sidebar === undefined && next.list === undefined) return;
    storage.setItem(key, JSON.stringify(next));
    if (!current) storage.removeItem(legacyLayoutKey(id, panelIds));
  };

  const covering = !!overlay && !collapsed && !!(sidebar || list);

  return (
    <div ref={frameRef} className="relative h-full">
      <ResizablePanelGroup orientation="horizontal" defaultLayout={legacy} onLayoutChanged={onLayoutChanged}>
        {!collapsed && sidebar && (
          <>
            <ResizablePanel
              id="sidebar"
              panelRef={sidebarPanel}
              defaultSize={saved?.sidebar ?? sidebarWidth}
              minSize={180}
              maxSize={480}
              groupResizeBehavior="preserve-pixel-size"
              className="bg-sidebar flex flex-col"
            >
              {sidebar}
            </ResizablePanel>
            <ResizableHandle className={covering && !list ? "z-30" : undefined} />
          </>
        )}
        {!collapsed && list && (
          <>
            <ResizablePanel
              id="list"
              panelRef={listPanel}
              defaultSize={saved?.list ?? listWidth}
              minSize={260}
              maxSize={720}
              groupResizeBehavior="preserve-pixel-size"
              className="flex flex-col"
            >
              {list}
            </ResizablePanel>
            <ResizableHandle className={covering ? "z-30" : undefined} />
          </>
        )}
        <ResizablePanel id="detail" minSize={320} className="min-w-0">
          <div ref={detailRef} className="h-full">
            {detail}
          </div>
        </ResizablePanel>
      </ResizablePanelGroup>
      {covering && overlayWidth > 0 && (
        <div className="bg-background absolute inset-y-0 left-0 z-20 flex flex-col" style={{ width: overlayWidth }}>
          {overlay}
        </div>
      )}
    </div>
  );
}

/**
 * 覆盖层的宽度: 从左边到详情栏左边的分隔线为止。拖分隔线、拉伸窗口都会改变详情栏的宽度, 跟着重算。
 */
function useOverlayWidth(
  frameRef: React.RefObject<HTMLDivElement | null>,
  detailRef: React.RefObject<HTMLDivElement | null>,
  enabled: boolean,
): number {
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const frame = frameRef.current;
    const detail = detailRef.current;
    if (!enabled || !frame || !detail) return;
    const measure = () => {
      // 分隔线 1px 宽, 留在覆盖层外面。
      const px = Math.round(detail.getBoundingClientRect().left - frame.getBoundingClientRect().left) - 1;
      setWidth(Math.max(0, px));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    observer.observe(detail);
    return () => observer.disconnect();
  }, [frameRef, detailRef, enabled]);
  return enabled ? width : 0;
}

/**
 * 窄屏: 列表与详情一次只显示一个, 侧栏是从左侧滑出、盖在列表上的抽屉。
 * 三栏都保持挂载、只隐藏, 返回列表时滚动位置与加载的页不丢。
 * 左边缘右滑: 在详情里是返回, 在列表里是拉出抽屉。
 */
function CompactPanes({ sidebar, list, detail, mobilePane, onMobilePaneChange, ownMobileNav = false, mobileTitle, mobileActions }: Props) {
  useI18n();
  const fallback: MobilePane = list ? "list" : "detail";
  const [own, setOwn] = useState<MobilePane>(fallback);
  const controlled = mobilePane !== undefined;
  const pane = (controlled ? mobilePane : own) ?? fallback;
  const go = (p: MobilePane) => (controlled ? onMobilePaneChange?.(p) : setOwn(p));

  // 没有列表的模块, 侧栏就是"列表": 抽屉盖在详情上。
  const base: MobilePane = list ? "list" : "detail";
  const drawerOpen = !!sidebar && pane === "sidebar";
  const shown: MobilePane = pane === "sidebar" ? base : pane;
  const back = shown === "detail" && list ? () => go("list") : null;
  const openSidebar = sidebar && !drawerOpen && shown === base ? () => go("sidebar") : null;

  const [listEl, setListEl] = useState<HTMLDivElement | null>(null);
  const detailSwipe = useEdgeSwipe(back, listEl);
  // 转场直接改元素的样式与动画, 经 ref 取元素 (state 里的元素不能在 effect 里改)。
  const listNode = useRef<HTMLDivElement | null>(null);
  const detailNode = useRef<HTMLDivElement | null>(null);
  const listRef = useCallback(
    (node: HTMLDivElement | null) => {
      listNode.current = node;
      setListEl(node);
    },
    [],
  );
  const detailRef = useCallback(
    (node: HTMLDivElement | null) => {
      detailSwipe(node);
      detailNode.current = node;
    },
    [detailSwipe],
  );
  usePushTransition(shown, listNode, detailNode);
  const baseNode = list ? listNode : detailNode;
  const drawerNode = useRef<HTMLDivElement | null>(null);
  const scrimNode = useRef<HTMLDivElement | null>(null);
  useDrawerDrag({
    area: baseNode,
    drawer: drawerNode,
    scrim: scrimNode,
    open: drawerOpen,
    enabled: !!sidebar && shown === base,
    onOpenChange: (open) => go(open ? "sidebar" : base),
  });
  const [drawerEl, setDrawerElState] = useState<HTMLDivElement | null>(null);
  const setDrawerEl = useCallback((node: HTMLDivElement | null) => {
    drawerNode.current = node;
    setDrawerElState(node);
  }, []);
  useBackAction(drawerOpen ? () => go(base) : null, drawerEl);

  const showBar = !ownMobileNav && (back || openSidebar || (!controlled && shown === "list"));

  return (
    <MobilePaneNavContext.Provider value={{ back, openSidebar }}>
      <div className="mobile-surface bg-background relative flex h-full flex-col" onScrollCapture={markScrolled}>
        {showBar && !(list && shown === "detail") && (
          <div className="mobile-bar titlebar border-border flex h-14 shrink-0 items-center gap-1 border-b px-1.5">
            {openSidebar && (
              <Button variant="ghost" size="icon" className="size-11 rounded-full" onClick={openSidebar} aria-label={t("菜单")}>
                <Menu className="size-5.5" />
              </Button>
            )}
            {shown === base && mobileTitle && <h1 className="min-w-0 flex-1 truncate text-lg font-semibold">{mobileTitle}</h1>}
            {shown === base && mobileActions}
            {/* 模块没接管切换时, 列表里点了一项也不会自动进详情, 留一个入口。 */}
            {!controlled && shown === "list" && (
              <Button variant="ghost" size="sm" className="ml-auto" onClick={() => go("detail")}>
                {t("详情")}
                <ChevronRight className="size-5" />
              </Button>
            )}
          </div>
        )}
        <div className="relative min-h-0 flex-1">
          {list && (
            <div ref={listRef} data-mobile-pane="" className={cn("bg-background absolute inset-0 flex flex-col", shown !== "list" && "hidden")}>
              {list}
            </div>
          )}
          {/* 有列表时详情是推入的下一级, 盖住整屏 (含底部模块栏), 侧滑时底栏随列表一起露出来。 */}
          <div
            ref={detailRef}
            data-mobile-pane=""
            className={cn("bg-background flex flex-col", list ? cn(FULL_PAGE, "shadow-lg") : "absolute inset-0", shown !== "detail" && "hidden")}
          >
            {list && showBar && shown === "detail" && (
              <div className="mobile-bar titlebar border-border flex h-14 shrink-0 items-center border-b px-1.5">
                <MobileNavButton kind="back" />
              </div>
            )}
            <div className="min-h-0 flex-1">{detail}</div>
          </div>
        </div>

        {sidebar && (
          <>
            <div
              ref={scrimNode}
              className={cn(
                "fixed inset-0 z-40 bg-black/40 transition-opacity duration-300",
                drawerOpen ? "opacity-100" : "pointer-events-none opacity-0",
              )}
              onClick={() => go(base)}
              aria-hidden
            />
            <div
              ref={setDrawerEl}
              className={cn(
                "bg-sidebar border-border fixed inset-y-0 left-0 z-40 flex w-[85%] max-w-80 flex-col border-r pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] transition-transform duration-300 ease-[cubic-bezier(0.2,0.8,0.2,1)]",
                // 收起时不带阴影, 否则屏幕左边缘总有一道灰。
                drawerOpen ? "translate-x-0 shadow-xl" : "-translate-x-full",
              )}
              inert={!drawerOpen}
            >
              {sidebar}
            </div>
          </>
        )}
      </div>
    </MobilePaneNavContext.Provider>
  );
}

/**
 * 滚动离开顶部时给所在的栏打 data-scrolled: 顶栏的分隔线这时才出现, 阅读页顶栏在主题滚出去后 (far) 显示主题。
 * 用捕获阶段统一听, 各模块的滚动容器不必逐个接。
 */
function markScrolled(e: React.UIEvent) {
  const target = e.target as HTMLElement;
  if (target.scrollHeight <= target.clientHeight) return;
  const pane = target.closest<HTMLElement>("[data-mobile-pane]");
  if (!pane) return;
  const state = target.scrollTop > 72 ? "far" : target.scrollTop > 2 ? "near" : "";
  if (state !== (pane.dataset.scrolled ?? "")) {
    if (state) pane.dataset.scrolled = state;
    else delete pane.dataset.scrolled;
  }
}

/**
 * 窄屏的推入 / 推出转场: 进详情时详情从右侧推入、列表向左错开三成; 返回时反过来。
 * 侧滑返回已经跟着手指划走了 (use-edge-swipe 打上 data-swiped-away), 不再放一遍。
 * 两层在动画期间都显示 (行内 display 盖过 hidden), 结束后交还给 class。
 */
function usePushTransition(
  shown: MobilePane,
  listNode: React.RefObject<HTMLElement | null>,
  detailNode: React.RefObject<HTMLElement | null>,
) {
  const prev = useRef(shown);
  useLayoutEffect(() => {
    const from = prev.current;
    prev.current = shown;
    return runPushTransition(from, shown, listNode.current, detailNode.current);
  }, [shown, listNode, detailNode]);
}

function runPushTransition(
  from: MobilePane,
  shown: MobilePane,
  listEl: HTMLElement | null,
  detailEl: HTMLElement | null,
): (() => void) | undefined {
  if (!listEl || !detailEl || from === shown || from === "sidebar" || shown === "sidebar") return undefined;
  const swiped = detailEl.dataset.swipedAway === "1";
  delete detailEl.dataset.swipedAway;
  delete detailEl.dataset.scrolled;
  if (swiped || reducedMotion()) return undefined;
  const entering = shown === "detail";
  const moving = entering ? listEl : detailEl;
  moving.style.display = "flex";
  const opts = { duration: MOVE_MS, easing: MOVE_EASE };
  const top = detailEl.animate(
    entering ? [{ transform: "translateX(100%)" }, { transform: "none" }] : [{ transform: "none" }, { transform: "translateX(100%)" }],
    opts,
  );
  listEl.animate(
    entering ? [{ transform: "none" }, { transform: "translateX(-30%)" }] : [{ transform: "translateX(-30%)" }, { transform: "none" }],
    opts,
  );
  const done = () => {
    moving.style.display = "";
  };
  top.onfinish = done;
  top.oncancel = done;
  return () => top.cancel();
}

/**
 * 放进模块工具栏的「返回」/「菜单」按钮, 只在窄屏且该动作可用时出现。
 * 要渲染在 PaneLayout 的栏内 (context 由它提供), 所以做成组件而不是让模块在外层调 hook。
 */
export function MobileNavButton({ kind, className }: { kind: "back" | "menu"; className?: string }) {
  useI18n();
  const nav = useMobilePaneNav();
  const action = kind === "back" ? nav?.back : nav?.openSidebar;
  if (!action) return null;
  return kind === "back" ? (
    <Button variant="ghost" size="icon" className={cn("size-11 shrink-0 rounded-full", className)} onClick={action} aria-label={t("返回")}>
      <ChevronLeft className="size-5.5" />
    </Button>
  ) : (
    <Button variant="ghost" size="icon" className={cn("size-11 shrink-0 rounded-full", className)} onClick={action} aria-label={t("菜单")}>
      <Menu className="size-5.5" />
    </Button>
  );
}
