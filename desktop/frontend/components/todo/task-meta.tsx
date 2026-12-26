"use client";

import { t } from "@/lib/i18n";

import { CalendarClock, Flag, Repeat } from "lucide-react";

import { isOverdue } from "@/components/todo/todo-model";
import { hm, parseLocalDateTime, shortDate } from "@/lib/date";
import type { TaskItem } from "@/lib/api";
import { cn } from "@/lib/utils";

/** 任务行与看板卡片共用的尾部标记: 重复、高优先级、截止时间 (过期标红)。 */
export function TaskMeta({ task, now, className }: { task: TaskItem; now: Date; className?: string }) {
  const due = task.due ? parseLocalDateTime(task.due) : null;
  const overdue = isOverdue(task, now);
  if (!task.recurring && !(task.priority > 0 && task.priority <= 4) && !due) return null;
  return (
    <span className={cn("flex shrink-0 items-center gap-2", className)}>
      {task.recurring && <Repeat className="text-muted-foreground size-3.5 shrink-0" aria-label={t("重复")} />}
      {task.priority > 0 && task.priority <= 4 && <Flag className="text-destructive size-3.5 shrink-0" aria-label={t("高")} />}
      {due && (
        <span className={cn("flex items-center gap-1 text-xs tabular-nums", overdue ? "text-destructive-strong" : "text-muted-foreground")}>
          <CalendarClock className="size-3.5" />
          {shortDate(due)}
          {!task.dueAllDay && ` ${hm(due)}`}
        </span>
      )}
    </span>
  );
}

/** 清单颜色圆点。 */
export function ListDot({ color, className }: { color: string; className?: string }) {
  return <span className={cn("size-2 shrink-0 rounded-full", className)} style={{ background: color }} />;
}
