"use client";

import { ChevronDown } from "lucide-react";

import { useI18n } from "@/components/locale-provider";
import { ScrollArea } from "@/components/ui/scroll-area";
import { setSectionCollapsed, type PanelSection } from "@/lib/side-panel";
import { cn } from "@/lib/utils";

/**
 * 右侧面板里可以收起的一部分: 标题行 (箭头 + 名称 + 右侧的操作按钮) 和可滚动的内容。
 * 展开的几部分平分面板剩下的高度, 收起的只占标题行。
 */
export function SectionFrame({
  section,
  title,
  collapsed,
  actions,
  children,
}: {
  section: PanelSection;
  title: string;
  collapsed: boolean;
  actions?: React.ReactNode;
  children: React.ReactNode;
}) {
  useI18n();
  return (
    <section className={cn("border-border flex min-h-0 flex-col border-t first:border-t-0", !collapsed && "flex-1")}>
      <div className="flex h-9 shrink-0 items-center gap-0.5 pr-1.5 pl-1">
        <button
          type="button"
          onClick={() => setSectionCollapsed(section, !collapsed)}
          aria-expanded={!collapsed}
          className="hover:bg-muted focus-visible:ring-ring flex min-w-0 flex-1 items-center gap-1 rounded-md px-1 py-1 text-left text-sm font-medium focus-visible:ring-2 focus-visible:outline-none"
        >
          <ChevronDown className={cn("text-muted-foreground size-4 shrink-0 transition-transform", collapsed && "-rotate-90")} />
          <span className="truncate">{title}</span>
        </button>
        {actions}
      </div>
      {!collapsed && <ScrollArea className="min-h-0 flex-1">{children}</ScrollArea>}
    </section>
  );
}
