"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useMemo, useState } from "react";

import { calendarColor } from "@/components/calendar/calendar-utils";
import type { TaskActions } from "@/components/todo/task-list";
import { ListDot, TaskMeta } from "@/components/todo/task-meta";
import { BOARD_COLUMNS, boardColumnOf, groupByColumn, type BoardColumn } from "@/components/todo/todo-model";
import { Checkbox } from "@/components/ui/checkbox";
import type { TaskItem } from "@/lib/api";
import { SELECTED_ROW } from "@/lib/selection";
import { cn } from "@/lib/utils";

/** 「已完成」一列先列这么多, 其余点「显示全部」; 完成的任务只增不减, 全列出来拖慢整个看板。 */
const DONE_PREVIEW = 30;

const getColumnTitle = (c: BoardColumn) =>
  c === "needs-action" ? t("待处理") : c === "in-process" ? t("进行中") : t("已完成");

const taskKey = (task: TaskItem) => `${task.accountId}/${task.id}`;

/**
 * 看板视图: 按任务状态分三列, 拖动卡片改状态 (写回服务器的 progress, 其它客户端也看得到)。
 * 手机上没有拖放, 用卡片上的勾选或编辑栏里的「状态」。
 */
export function TaskBoard({
  tasks,
  showList,
  onMove,
  ...actions
}: TaskActions & {
  tasks: TaskItem[];
  /** 「全部」里卡片标出所属清单; 单个清单里不用。 */
  showList: boolean;
  onMove: (task: TaskItem, column: BoardColumn) => void;
}) {
  const { locale } = useI18n();
  const columns = useMemo(() => groupByColumn(tasks, locale), [tasks, locale]);
  const [dragging, setDragging] = useState<TaskItem | null>(null);
  const [over, setOver] = useState<BoardColumn | null>(null);
  const [showAllDone, setShowAllDone] = useState(false);

  function drop(column: BoardColumn) {
    const task = dragging;
    setDragging(null);
    setOver(null);
    if (task && boardColumnOf(task) !== column) onMove(task, column);
  }

  return (
    <div className="flex h-full min-h-0 snap-x snap-mandatory gap-3 overflow-x-auto p-3 max-md:px-2">
      {BOARD_COLUMNS.map((column) => {
        const items = columns[column];
        const limited = column === "completed" && !showAllDone && items.length > DONE_PREVIEW;
        const shown = limited ? items.slice(0, DONE_PREVIEW) : items;
        const accepting = dragging !== null && boardColumnOf(dragging) !== column;
        return (
          <section
            key={column}
            onDragOver={(e) => {
              if (!accepting) return;
              e.preventDefault();
              e.dataTransfer.dropEffect = "move";
              if (over !== column) setOver(column);
            }}
            onDragLeave={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver((cur) => (cur === column ? null : cur));
            }}
            onDrop={(e) => {
              e.preventDefault();
              drop(column);
            }}
            className={cn(
              "bg-muted/40 flex min-h-0 w-72 min-w-52 flex-1 snap-start flex-col rounded-lg max-md:w-[85%] max-md:flex-none",
              over === column && "bg-muted ring-ring ring-1",
            )}
          >
            <h3 className="text-muted-foreground flex shrink-0 items-center gap-1.5 px-3 pt-2.5 pb-1.5 text-xs font-medium">
              {getColumnTitle(column)}
              <span className="tabular-nums">{items.length}</span>
            </h3>
            <ul className="czl-scroll flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto px-2 pb-2">
              {shown.map((task) => (
                <TaskCard
                  key={taskKey(task)}
                  task={task}
                  showList={showList}
                  dragging={dragging !== null && taskKey(dragging) === taskKey(task)}
                  onDragStart={() => setDragging(task)}
                  onDragEnd={() => {
                    setDragging(null);
                    setOver(null);
                  }}
                  {...actions}
                />
              ))}
              {limited && (
                <li>
                  <button
                    type="button"
                    onClick={() => setShowAllDone(true)}
                    className="text-muted-foreground hover:text-foreground w-full py-1.5 text-xs"
                  >
                    {t("显示全部 {0} 项", items.length)}
                  </button>
                </li>
              )}
              {items.length === 0 && (
                <li className="text-muted-foreground/70 py-6 text-center text-xs">{t("没有任务")}</li>
              )}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

function TaskCard({
  task,
  showList,
  dragging,
  onDragStart,
  onDragEnd,
  calendars,
  editing,
  now,
  onOpen,
  onToggle,
}: TaskActions & {
  task: TaskItem;
  showList: boolean;
  dragging: boolean;
  onDragStart: () => void;
  onDragEnd: () => void;
}) {
  useI18n();
  const selected = editing?.accountId === task.accountId && editing.id === task.id;
  const list = calendars.find((c) => c.accountId === task.accountId && c.id === task.calendarId);
  return (
    <li
      draggable
      onDragStart={(e) => {
        e.dataTransfer.effectAllowed = "move";
        // Chromium 不带数据时不开始拖动; 实际按组件状态里的任务处理。
        e.dataTransfer.setData("text/plain", task.title);
        onDragStart();
      }}
      onDragEnd={onDragEnd}
      onClick={() => onOpen(task)}
      className={cn(
        "bg-card border-border hover:bg-card-hover flex cursor-default flex-col gap-1.5 rounded-md border px-2.5 py-2 shadow-xs transition-colors",
        selected && SELECTED_ROW,
        dragging && "opacity-50",
      )}
    >
      <div className="flex items-start gap-2">
        <span onClick={(e) => e.stopPropagation()} className="flex pt-0.5">
          <Checkbox checked={task.completed} onCheckedChange={(v) => onToggle(task, v === true)} aria-label={t("完成")} />
        </span>
        <span className={cn("line-clamp-2 min-w-0 flex-1 text-sm break-words", task.completed && "text-muted-foreground line-through")}>
          {task.title || t("(无标题)")}
        </span>
      </div>
      {(showList || task.due || task.recurring || (task.priority > 0 && task.priority <= 4)) && (
        <div className="flex items-center gap-2 pl-6">
          {showList && list && (
            <span className="text-muted-foreground flex min-w-0 items-center gap-1.5 text-xs">
              <ListDot color={calendarColor(calendars, task.accountId, task.calendarId)} />
              <span className="truncate">{list.name}</span>
            </span>
          )}
          <TaskMeta task={task} now={now} className="ml-auto" />
        </div>
      )}
    </li>
  );
}
