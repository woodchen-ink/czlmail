import { calendarKey } from "@/components/calendar/calendar-utils";
import { prioRank } from "@/components/todo/task-editor";
import { addDays, parseLocalDateTime, startOfDay } from "@/lib/date";
import type { TaskItem } from "@/lib/api";

/** 侧栏选中的范围: 全部清单 / 某个清单 (calendarKey) / 旗标邮件。 */
export type TodoScope = { kind: "all" } | { kind: "list"; key: string } | { kind: "emails" };

/** 列表视图的分组, 按截止时间。 */
export type DateGroup = "overdue" | "today" | "later" | "someday" | "done";

/** 看板的列, 按 JSCalendar 的 progress; 别的客户端写的 failed 算待处理, cancelled 算完成。 */
export type BoardColumn = "needs-action" | "in-process" | "completed";

export const BOARD_COLUMNS: BoardColumn[] = ["needs-action", "in-process", "completed"];

export function boardColumnOf(task: TaskItem): BoardColumn {
  if (task.completed) return "completed";
  return task.progress === "in-process" ? "in-process" : "needs-action";
}

export function inScope(task: TaskItem, scope: TodoScope): boolean {
  return scope.kind !== "list" || calendarKey(task.accountId, task.calendarId) === scope.key;
}

/** 有截止的在前, 再按截止时间、优先级、标题。 */
export function compareOpen(locale: string) {
  return (a: TaskItem, b: TaskItem) => {
    if (!!a.due !== !!b.due) return a.due ? -1 : 1;
    if (a.due && b.due && a.due !== b.due) return a.due < b.due ? -1 : 1;
    return prioRank(a.priority) - prioRank(b.priority) || a.title.localeCompare(b.title, locale);
  };
}

/** 最近完成的在前。 */
export function compareDone(a: TaskItem, b: TaskItem) {
  return a.updated < b.updated ? 1 : -1;
}

/** 全天任务当天都不算过期; 定时任务过了时刻就算。 */
export function isOverdue(task: TaskItem, now: Date): boolean {
  if (!task.due || task.completed) return false;
  const due = parseLocalDateTime(task.due);
  return task.dueAllDay ? due < startOfDay(now) : due < now;
}

export function groupByDate(tasks: TaskItem[], now: Date, locale: string): Record<DateGroup, TaskItem[]> {
  const tomorrow = addDays(startOfDay(now), 1);
  const out: Record<DateGroup, TaskItem[]> = { overdue: [], today: [], later: [], someday: [], done: [] };
  for (const task of [...tasks].sort(compareOpen(locale))) {
    if (task.completed) out.done.push(task);
    else if (!task.due) out.someday.push(task);
    else if (isOverdue(task, now)) out.overdue.push(task);
    else if (parseLocalDateTime(task.due) < tomorrow) out.today.push(task);
    else out.later.push(task);
  }
  out.done.sort(compareDone);
  return out;
}

export function groupByColumn(tasks: TaskItem[], locale: string): Record<BoardColumn, TaskItem[]> {
  const out: Record<BoardColumn, TaskItem[]> = { "needs-action": [], "in-process": [], completed: [] };
  for (const task of [...tasks].sort(compareOpen(locale))) out[boardColumnOf(task)].push(task);
  out.completed.sort(compareDone);
  return out;
}

/** 拖到某一列后的任务状态 (乐观更新用, 与后端 setTaskProgress 写入的一致)。 */
export function movedTo(task: TaskItem, column: BoardColumn): TaskItem {
  return { ...task, progress: column, completed: column === "completed" };
}
