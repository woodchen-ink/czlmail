"use client";

import { dateLocale, t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import { numericDate } from "@/lib/format";

import { useEffect, useRef, useState } from "react";
import { Ellipsis } from "lucide-react";

import { CalendarSections } from "@/components/side-panel/calendar-sections";
import { TodoSection } from "@/components/side-panel/todo-section";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { Module } from "@/lib/app-bus";
import { MAIL_TOOLBAR_ROW } from "@/lib/mail-toolbar-layout";
import {
  PANEL_MAX_WIDTH,
  PANEL_MIN_WIDTH,
  PANEL_SECTIONS,
  sectionLabel,
  setSectionShown,
  updateSidePanel,
  useSidePanel,
  type PanelSection,
} from "@/lib/side-panel";
import { cn } from "@/lib/utils";

/** 列模式时左边的模块 (邮件三栏等) 至少留这么宽, 放不下就改成盖在右缘上的浮层。 */
export const MAIN_MIN_WIDTH = 760;

/**
 * 应用级的右侧面板, 在 app-shell 里 <main> 的右边, 切换模块时不关: 小月历、议程、待办。
 *
 * - column: 占一列, 左缘可以拖动改宽度 (记在本机);
 * - overlay: 窗口太窄时盖在右缘上, Esc 或点面板外面关掉。
 *
 * 顶行与邮件各栏的顶栏同高 (MAIL_TOOLBAR_ROW, .titlebar): Windows 上它贴着窗口右缘, 会给右上角的窗口按钮让出位置 (window-controls.tsx)。
 */
export function SidePanel({
  module,
  sections,
  mode,
  onClose,
  toggleRef,
  taskFlags,
}: {
  module: Module;
  /** 设置 → 标签里开了「用旗标标记待办」: 待办部分也列出旗标邮件。 */
  taskFlags: boolean;
  /** 这个模块里要显示的部分 (已去掉与模块重复、账号不支持的)。 */
  sections: PanelSection[];
  mode: "column" | "overlay";
  onClose: () => void;
  /** 模块栏里的开关按钮: 浮层模式下点它不算「点了外面」, 由它自己关。 */
  toggleRef: React.RefObject<HTMLElement | null>;
}) {
  useI18n();
  const prefs = useSidePanel();
  const rootRef = useRef<HTMLElement>(null);
  const [now, setNow] = useState(() => new Date());
  const [dragWidth, setDragWidth] = useState<number | null>(null);
  const width = dragWidth ?? prefs.width;

  useEffect(() => {
    const timer = setInterval(() => setNow(new Date()), 60 * 1000);
    return () => clearInterval(timer);
  }, []);

  // 浮层: Esc 或点面板外面关掉。菜单、弹窗渲染在 body 下 (portal), 点它们不算外面。
  useEffect(() => {
    if (mode !== "overlay") return;
    // 捕获阶段先接住: 这一下 Esc 只关浮层, 不再交给下面的模块 (邮件里会顺带退出专注阅读)。
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || document.querySelector("[role=menu], [role=dialog], [role=alertdialog]")) return;
      // 面板里的输入框 (待办的快速新建) 自己处理 Esc: 先收起输入框, 再按一次才关浮层。
      if (e.target instanceof Element && rootRef.current?.contains(e.target) && e.target.closest("input, textarea")) return;
      e.preventDefault();
      e.stopPropagation();
      onClose();
    };
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target;
      if (!(target instanceof Element)) return;
      if (rootRef.current?.contains(target) || toggleRef.current?.contains(target)) return;
      if (target.closest("[data-radix-popper-content-wrapper], [role=menu], [role=dialog], [role=alertdialog]")) return;
      onClose();
    };
    window.addEventListener("keydown", onKey, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, [mode, onClose, toggleRef]);

  // 拖左缘改宽度: 拖动中只改本地状态, 松手才记下来; 不能挤得左边放不下 (那样就变成浮层了)。
  function startResize(e: React.PointerEvent<HTMLDivElement>) {
    if (e.button !== 0) return;
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = width;
    const room = rootRef.current?.parentElement?.clientWidth ?? window.innerWidth;
    const max = Math.max(PANEL_MIN_WIDTH, Math.min(PANEL_MAX_WIDTH, startWidth + (room - startWidth - MAIN_MIN_WIDTH)));
    let latest = startWidth;
    const onMove = (ev: PointerEvent) => {
      latest = Math.round(Math.min(max, Math.max(PANEL_MIN_WIDTH, startWidth + startX - ev.clientX)));
      setDragWidth(latest);
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      document.body.style.removeProperty("cursor");
      updateSidePanel(() => ({ width: latest }));
      setDragWidth(null);
    };
    document.body.style.cursor = "col-resize";
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  }

  const showMonth = sections.includes("month");
  const showAgenda = sections.includes("agenda");
  const showTodo = sections.includes("todo");

  return (
    <aside
      ref={rootRef}
      aria-label={t("侧边面板")}
      style={{ width }}
      className={cn(
        "bg-background border-border flex flex-col border-l",
        mode === "column" ? "relative shrink-0" : "absolute inset-y-0 right-0 z-40 shadow-xl",
      )}
    >
      {mode === "column" && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label={t("调整侧边面板宽度")}
          onPointerDown={startResize}
          className="hover:bg-ring/40 absolute inset-y-0 -left-[3px] z-10 w-[5px] cursor-col-resize transition-colors"
        />
      )}
      <div className={`${MAIL_TOOLBAR_ROW} gap-1 pr-1.5 pl-3`}>
        <span className="min-w-0 flex-1 truncate text-sm font-medium first-letter:uppercase">{headerDate(now)}</span>
        <SectionsMenu onClose={onClose} />
      </div>
      <div className="flex min-h-0 flex-1 flex-col">
        {(showMonth || showAgenda) && (
          <CalendarSections
            module={module}
            showMonth={showMonth}
            showAgenda={showAgenda}
            agendaCollapsed={!!prefs.collapsed.agenda}
          />
        )}
        {showTodo && <TodoSection module={module} collapsed={!!prefs.collapsed.todo} taskFlags={taskFlags} />}
      </div>
    </aside>
  );
}

/** Today in the panel's top row: weekday and the app's numeric date (Čt 17.12.), short enough to leave room for the window buttons. */
function headerDate(d: Date): string {
  const weekday = new Intl.DateTimeFormat(dateLocale(), { weekday: "short" }).format(d);
  return `${weekday} ${numericDate(d, { year: "never" })}`;
}

/** 面板顶行的「…」菜单: 勾选显示哪些部分 (与模块栏按钮的右键菜单、设置 → 外观里的同一项一致)。 */
function SectionsMenu({ onClose }: { onClose: () => void }) {
  useI18n();
  const prefs = useSidePanel();
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="icon" className="size-7" aria-label={t("更多操作")} title={t("更多操作")}>
          <Ellipsis className="size-4" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-44">
        {PANEL_SECTIONS.map((s) => (
          <DropdownMenuCheckboxItem
            key={s}
            checked={prefs.sections[s]}
            onCheckedChange={(on) => setSectionShown(s, on === true)}
            onSelect={(e) => e.preventDefault()}
          >
            {sectionLabel(s)}
          </DropdownMenuCheckboxItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={onClose}>{t("关闭侧边面板")}</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
