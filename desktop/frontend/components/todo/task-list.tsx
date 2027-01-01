"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useMemo, useState } from "react";
import { ChevronDown, ChevronRight, Mail } from "lucide-react";

import { calendarColor } from "@/components/calendar/calendar-utils";
import { ListDot, TaskMeta } from "@/components/todo/task-meta";
import { groupByDate } from "@/components/todo/todo-model";
import { Checkbox } from "@/components/ui/checkbox";
import { shortDate } from "@/lib/date";
import type { Calendar, EmailSummary, TaskItem } from "@/lib/api";
import { cn } from "@/lib/utils";
import { SELECTED_ROW } from "@/lib/selection";

export interface TaskActions {
  calendars: Calendar[];
  editing: TaskItem | null;
  now: Date;
  onOpen: (task: TaskItem) => void;
  onToggle: (task: TaskItem, done: boolean) => void;
}

/** 列表视图: 已过期 / 今天 / 之后 / 没有日期, 旗标邮件 (只在「全部」里), 已完成折叠在最后。 */
export function TaskListView({
  tasks,
  emails,
  onOpenEmail,
  onCompleteEmail,
  ...actions
}: TaskActions & {
  tasks: TaskItem[];
  /** null 表示这一页不列旗标邮件。 */
  emails: EmailSummary[] | null;
  onOpenEmail: (e: EmailSummary) => void;
  onCompleteEmail: (e: EmailSummary) => void;
}) {
  const { locale } = useI18n();
  const [showDone, setShowDone] = useState(false);
  const groups = useMemo(() => groupByDate(tasks, actions.now, locale), [tasks, actions.now, locale]);

  return (
    <>
      <TaskGroup title={t("已过期")} tone="danger" items={groups.overdue} {...actions} />
      <TaskGroup title={t("今天")} items={groups.today} {...actions} />
      <TaskGroup title={t("之后")} items={groups.later} {...actions} />
      <TaskGroup title={t("没有日期")} items={groups.someday} {...actions} />
      {emails && emails.length > 0 && (
        <section>
          <GroupTitle title={t("旗标邮件")} count={emails.length} />
          <FlaggedEmails emails={emails} onOpen={onOpenEmail} onComplete={onCompleteEmail} />
        </section>
      )}
      {groups.done.length > 0 && (
        <section>
          <button
            type="button"
            onClick={() => setShowDone((v) => !v)}
            className="text-muted-foreground hover:text-foreground flex w-full items-center gap-1 px-4 pt-4 pb-1 text-xs font-medium"
          >
            {showDone ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
            {t("已完成")}
            <span className="tabular-nums">{groups.done.length}</span>
          </button>
          {showDone && <TaskGroup items={groups.done} {...actions} />}
        </section>
      )}
    </>
  );
}

/** 打了待办旗标的邮件; 勾选即完成 (去掉旗标), 点开跳到邮件模块。 */
export function FlaggedEmails({
  emails,
  onOpen,
  onComplete,
}: {
  emails: EmailSummary[];
  onOpen: (e: EmailSummary) => void;
  onComplete: (e: EmailSummary) => void;
}) {
  useI18n();
  return (
    <ul>
      {emails.map((e) => (
        <li
          key={`${e.accountId}/${e.id}`}
          className="hover:bg-muted flex cursor-default items-center gap-3 px-4 py-2 max-md:min-h-13"
          onClick={() => onOpen(e)}
        >
          <span onClick={(ev) => ev.stopPropagation()} className="flex">
            <Checkbox checked={false} onCheckedChange={() => onComplete(e)} aria-label={t("标记为已完成")} />
          </span>
          <Mail className="text-muted-foreground size-3.5 shrink-0" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm max-md:text-base">{e.subject || t("(无主题)")}</span>
            <span className="text-muted-foreground block truncate text-xs">
              {e.from?.[0]?.name || e.from?.[0]?.email || ""}
            </span>
          </span>
          <span className="text-muted-foreground shrink-0 text-xs tabular-nums">{shortDate(new Date(e.receivedAt))}</span>
        </li>
      ))}
    </ul>
  );
}

function GroupTitle({ title, count, tone }: { title: string; count: number; tone?: "danger" }) {
  return (
    <h3 className={cn("flex items-center gap-1.5 px-4 pt-4 pb-1 text-xs font-medium", tone === "danger" ? "text-destructive-strong" : "text-muted-foreground")}>
      {title}
      <span className="tabular-nums">{count}</span>
    </h3>
  );
}

function TaskGroup({
  title,
  tone,
  items,
  calendars,
  editing,
  now,
  onOpen,
  onToggle,
}: TaskActions & { title?: string; tone?: "danger"; items: TaskItem[] }) {
  useI18n();
  if (items.length === 0) return null;
  return (
    <section>
      {title && <GroupTitle title={title} count={items.length} tone={tone} />}
      <ul>
        {items.map((task) => {
          const selected = editing?.accountId === task.accountId && editing.id === task.id;
          return (
            <li
              key={`${task.accountId}/${task.id}`}
              className={cn("hover:bg-muted flex cursor-default items-center gap-3 px-4 py-2 max-md:min-h-13", selected && SELECTED_ROW)}
              onClick={() => onOpen(task)}
            >
              <span onClick={(e) => e.stopPropagation()} className="flex">
                <Checkbox checked={task.completed} onCheckedChange={(v) => onToggle(task, v === true)} aria-label={t("完成")} />
              </span>
              <ListDot color={calendarColor(calendars, task.accountId, task.calendarId)} />
              <span className={cn("min-w-0 flex-1 truncate text-sm max-md:text-base", task.completed && "text-muted-foreground line-through")}>
                {task.title || t("(无标题)")}
              </span>
              {task.progress === "in-process" && (
                <span className="text-muted-foreground shrink-0 text-xs">{t("进行中")}</span>
              )}
              <TaskMeta task={task} now={now} />
            </li>
          );
        })}
      </ul>
    </section>
  );
}
