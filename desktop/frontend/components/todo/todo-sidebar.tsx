"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { ListTodo, Mail, Pencil, Plus, Trash2, UserRound, type LucideIcon } from "lucide-react";

import { calendarColor, calendarKey } from "@/components/calendar/calendar-utils";
import { ListDot } from "@/components/todo/task-meta";
import type { TodoScope } from "@/components/todo/todo-model";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import type { Account, Calendar } from "@/lib/api";
import { cn } from "@/lib/utils";
import { SELECTED_NAV } from "@/lib/selection";

/**
 * 待办的侧栏: 全部 / 旗标邮件 / 各清单 (按账号分组)。清单就是日历, 在这里新建、改名、删除与日历模块里是同一个对象。
 */
export function TodoSidebar({
  scope,
  onScope,
  accounts,
  lists,
  calendars,
  openCounts,
  totalOpen,
  emailCount,
  onCreateList,
  onEditList,
  onDeleteList,
}: {
  scope: TodoScope;
  onScope: (scope: TodoScope) => void;
  accounts: Account[];
  /** 列出的清单: 可写的日历, 以及只读但里面有任务的。 */
  lists: Calendar[];
  calendars: Calendar[];
  /** 各清单未完成的任务数, 键为 calendarKey。 */
  openCounts: Map<string, number>;
  totalOpen: number;
  /** 没开待办旗标时为 null, 不列「旗标邮件」。 */
  emailCount: number | null;
  onCreateList: (accountId: string) => void;
  onEditList: (calendar: Calendar) => void;
  onDeleteList: (calendar: Calendar) => void;
}) {
  useI18n();
  const grouped = new Map<string, Calendar[]>();
  for (const c of lists) grouped.set(c.accountId, [...(grouped.get(c.accountId) ?? []), c]);
  // 账号顺序跟设置里排的一致 (ListAccounts 已排好)。
  const order = accounts.map((a) => a.id).filter((id) => grouped.has(id));
  const accountName = (id: string) => accounts.find((a) => a.id === id)?.name ?? id;
  const isList = (key: string) => scope.kind === "list" && scope.key === key;

  return (
    <div className="czl-scroll h-full min-h-0 overflow-y-auto px-2 py-2">
      <SidebarItem
        icon={ListTodo}
        label={t("全部")}
        count={totalOpen}
        active={scope.kind === "all"}
        onClick={() => onScope({ kind: "all" })}
      />
      {emailCount !== null && (
        <SidebarItem
          icon={Mail}
          label={t("旗标邮件")}
          count={emailCount}
          active={scope.kind === "emails"}
          onClick={() => onScope({ kind: "emails" })}
        />
      )}
      {order.map((accountId) => (
        <section key={accountId} className="mt-3 flex flex-col gap-0.5">
          <div className="group/acc flex items-center">
            <p className="text-muted-foreground flex min-w-0 flex-1 items-center gap-1.5 px-2 py-1 text-xs">
              <UserRound className="size-3.5" />
              <span className="truncate">{order.length > 1 ? accountName(accountId) : t("清单")}</span>
            </p>
            <button data-touch-target
              type="button"
              aria-label={t("新建清单")}
              title={t("新建清单")}
              onClick={() => onCreateList(accountId)}
              className="text-muted-foreground hover:bg-muted hover:text-foreground rounded-sm p-1 opacity-0 group-hover/acc:opacity-100 focus-visible:opacity-100 max-md:opacity-100 pointer-coarse:opacity-100"
            >
              <Plus className="size-3.5" />
            </button>
          </div>
          {grouped.get(accountId)!.map((c) => {
            const key = calendarKey(c.accountId, c.id);
            const item = (
              <SidebarItem
                dot={calendarColor(calendars, c.accountId, c.id)}
                label={c.name}
                count={openCounts.get(key) ?? 0}
                active={isList(key)}
                onClick={() => onScope({ kind: "list", key })}
              />
            );
            const mayAdmin = !c.myRights || c.myRights.mayAdmin !== false;
            if (!mayAdmin) return <div key={key}>{item}</div>;
            return (
              <ContextMenu key={key}>
                <ContextMenuTrigger asChild>
                  <div>{item}</div>
                </ContextMenuTrigger>
                <ContextMenuContent className="w-44">
                  <ContextMenuItem onSelect={() => onEditList(c)}>
                    <Pencil />
                    {t("编辑清单")}</ContextMenuItem>
                  {!c.isDefault && (
                    <>
                      <ContextMenuSeparator />
                      <ContextMenuItem variant="destructive" onSelect={() => onDeleteList(c)}>
                        <Trash2 />
                        {t("删除清单")}</ContextMenuItem>
                    </>
                  )}
                </ContextMenuContent>
              </ContextMenu>
            );
          })}
        </section>
      ))}
    </div>
  );
}

function SidebarItem({
  icon: Icon,
  dot,
  label,
  count,
  active,
  onClick,
}: {
  icon?: LucideIcon;
  dot?: string;
  label: string;
  count: number;
  active: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        "flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-sm transition-colors",
        "hover:bg-muted focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
        active && cn(SELECTED_NAV, "font-medium"),
      )}
    >
      {Icon ? (
        <Icon className="text-muted-foreground size-4 shrink-0" />
      ) : (
        <span className="flex size-4 shrink-0 items-center justify-center">
          <ListDot color={dot ?? ""} />
        </span>
      )}
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {count > 0 && <span className="text-muted-foreground text-xs tabular-nums">{count}</span>}
    </button>
  );
}
