"use client";

import { getLocale, t, tContext } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useMemo, useState } from "react";
import { Mail, Plus } from "lucide-react";
import { toast } from "sonner";

import { calendarColor } from "@/components/calendar/calendar-utils";
import { SectionFrame } from "@/components/side-panel/section-frame";
import { ListDot, TaskMeta } from "@/components/todo/task-meta";
import { groupByDate } from "@/components/todo/todo-model";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { supports } from "@/lib/account-features";
import { Events, api, errorMessage, onEvent, type Calendar, type EmailSummary, type PIMChange, type TaskItem } from "@/lib/api";
import { requestOpenEmail, requestOpenTask, send, type Module } from "@/lib/app-bus";
import { toDateInput } from "@/lib/date";
import { cn } from "@/lib/utils";
import { main } from "@/wailsjs/go/models";

const sameTask = (a: TaskItem, b: TaskItem) => a.accountId === b.accountId && a.id === b.id;

/**
 * 右侧面板的待办: 过期和今天到期的任务, 打开了「用旗标标记待办」时还有旗标邮件 (与待办模块同一份数据)。
 * 勾选就地完成, 点标题在待办 / 邮件模块里打开; 「+」新建一个今天到期的任务。
 * 小月历选的日子不影响这里: 过期的、没有日期的任务放不进按天的列表。
 */
export function TodoSection({ module, collapsed, taskFlags }: { module: Module; collapsed: boolean; taskFlags: boolean }) {
  useI18n();
  const [now, setNow] = useState(() => new Date());
  const [tasks, setTasks] = useState<TaskItem[]>([]);
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [emails, setEmails] = useState<EmailSummary[]>([]);
  const [adding, setAdding] = useState(false);
  const [title, setTitle] = useState("");

  useEffect(() => {
    const timer = setInterval(() => setNow(new Date()), 60 * 1000);
    return () => clearInterval(timer);
  }, []);

  // 读取函数只返回数据, 由调用方放进状态。
  const fetchTasks = useCallback(async (): Promise<{ tasks: TaskItem[]; calendars: Calendar[] } | null> => {
    try {
      const [items, accs, cals] = await Promise.all([api.listTasks(), api.listAccounts(), api.listCalendars()]);
      const ids = new Set((accs ?? []).filter((a) => supports(a, "calendars")).map((a) => a.id));
      return { tasks: items ?? [], calendars: (cals ?? []).filter((c) => ids.has(c.accountId)) };
    } catch {
      // 面板是附带的, 读不到时只是空着。
      return null;
    }
  }, []);

  const reloadTasks = useCallback(
    () =>
      fetchTasks().then((r) => {
        if (!r) return;
        setTasks(r.tasks);
        setCalendars(r.calendars);
      }),
    [fetchTasks],
  );

  const reloadEmails = useCallback(
    () =>
      (taskFlags ? api.listTodoEmails() : Promise.resolve([]))
        .then((list) => setEmails(list ?? []))
        .catch(() => {}),
    [taskFlags],
  );

  // 换模块时也重读 (可能刚在待办模块里改过)。
  useEffect(() => {
    void reloadTasks();
    void reloadEmails();
  }, [reloadTasks, reloadEmails, module]);

  useEffect(() => {
    const offPim = onEvent(Events.pimChanged, (c: PIMChange) => {
      if (c.type === "" || c.type === "CalendarEvent" || c.type === "Calendar") void reloadTasks();
    });
    // 同步时 mail:changed 一轮会来好几次, 合并成一次本地查询。
    let timer: ReturnType<typeof setTimeout> | undefined;
    const offMail = onEvent(Events.mailChanged, () => {
      if (!taskFlags) return;
      clearTimeout(timer);
      timer = setTimeout(() => void reloadEmails(), 500);
    });
    const offAccounts = onEvent(Events.accountsChanged, () => void reloadTasks());
    return () => {
      offPim();
      offMail();
      offAccounts();
      clearTimeout(timer);
    };
  }, [taskFlags, reloadTasks, reloadEmails]);

  const groups = useMemo(() => groupByDate(tasks, now, getLocale()), [tasks, now]);
  const writable = useMemo(
    () => calendars.filter((c) => !c.myRights || c.myRights.mayWriteAll || c.myRights.mayWriteOwn),
    [calendars],
  );
  const target = writable.find((c) => c.isDefault) || writable[0];

  async function complete(task: TaskItem) {
    setTasks((prev) => prev.map((x) => (sameTask(x, task) ? { ...x, completed: true, progress: "completed" } : x)));
    try {
      await api.setTaskProgress(task.accountId, task.id, "completed");
    } catch (err) {
      toast.error(errorMessage(err));
      void reloadTasks();
    }
  }

  async function completeEmail(e: EmailSummary) {
    setEmails((prev) => prev.filter((x) => !(x.accountId === e.accountId && x.id === e.id)));
    try {
      await api.setTaskFlag(e.accountId, [e.id], "completed");
    } catch (err) {
      toast.error(errorMessage(err));
      void reloadEmails();
    }
  }

  function cancelAdd() {
    setTitle("");
    setAdding(false);
  }

  async function add() {
    const text = title.trim();
    cancelAdd();
    if (!text || !target) return;
    try {
      await api.saveTask(
        main.TaskInput.createFrom({
          accountId: target.accountId,
          id: "",
          calendarId: target.id,
          title: text,
          description: "",
          due: `${toDateInput(now)}T00:00:00`,
          dueAllDay: true,
          priority: 0,
          completed: false,
          progress: "",
        }),
      );
      void reloadTasks();
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  function openTask(task: TaskItem) {
    requestOpenTask({ accountId: task.accountId, id: task.id });
    send("navigate", { module: "todo" });
  }

  function openEmail(e: EmailSummary) {
    send("navigate", { module: "mail" });
    requestOpenEmail({ accountId: e.accountId, emailId: e.id });
  }

  const empty = groups.overdue.length === 0 && groups.today.length === 0 && emails.length === 0;

  return (
    <SectionFrame
      section="todo"
      title={tContext("module", "待办")}
      collapsed={collapsed}
      actions={
        target && (
          <Button
            variant="ghost"
            size="icon"
            className="size-7"
            title={t("新建今天到期的任务")}
            aria-label={t("新建今天到期的任务")}
            onClick={() => setAdding(true)}
          >
            <Plus className="size-4" />
          </Button>
        )
      }
    >
      <div className="flex flex-col pb-3">
        {adding && (
          // 用表单提交而不是 onKeyDown 认 Enter: 输入法选词时的 Enter 不会提交。
          // 失焦只收起空的输入框, 不提交: 提交或 Esc 后输入框被移除时还会再来一次 blur, 拿的是旧标题。
          <form
            className="px-3 pt-1 pb-2"
            onSubmit={(e) => {
              e.preventDefault();
              void add();
            }}
          >
            <Input
              autoFocus
              value={title}
              placeholder={t("今天要做什么？按 Enter 添加")}
              className="h-8 text-sm"
              onChange={(e) => setTitle(e.target.value)}
              onBlur={() => {
                if (!title.trim()) cancelAdd();
              }}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  cancelAdd();
                }
              }}
            />
          </form>
        )}
        {empty && !adding && <p className="text-muted-foreground px-3 py-1 text-sm">{t("没有过期或今天到期的待办")}</p>}
        <TaskRows title={t("已过期")} tone="danger" items={groups.overdue} calendars={calendars} now={now} onOpen={openTask} onDone={complete} />
        <TaskRows title={t("今天")} items={groups.today} calendars={calendars} now={now} onOpen={openTask} onDone={complete} />
        {emails.length > 0 && (
          <div className="flex flex-col">
            <GroupTitle title={t("旗标邮件")} count={emails.length} />
            <ul>
              {emails.map((e) => (
                <li key={`${e.accountId}/${e.id}`} className="hover:bg-muted flex items-center gap-2 px-3 py-1.5">
                  <Checkbox checked={false} onCheckedChange={() => void completeEmail(e)} aria-label={t("标记为已完成")} />
                  <Mail className="text-muted-foreground size-3.5 shrink-0" />
                  <button type="button" className="min-w-0 flex-1 truncate text-left text-sm" onClick={() => openEmail(e)}>
                    {e.subject || t("(无主题)")}
                  </button>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </SectionFrame>
  );
}

function GroupTitle({ title, count, tone }: { title: string; count: number; tone?: "danger" }) {
  return (
    <h3 className={cn("flex items-center gap-1.5 px-3 pt-2 pb-0.5 text-xs font-medium", tone === "danger" ? "text-destructive-strong" : "text-muted-foreground")}>
      {title}
      <span className="tabular-nums">{count}</span>
    </h3>
  );
}

function TaskRows({
  title,
  tone,
  items,
  calendars,
  now,
  onOpen,
  onDone,
}: {
  title: string;
  tone?: "danger";
  items: TaskItem[];
  calendars: Calendar[];
  now: Date;
  onOpen: (task: TaskItem) => void;
  onDone: (task: TaskItem) => void;
}) {
  useI18n();
  if (items.length === 0) return null;
  return (
    <div className="flex flex-col">
      <GroupTitle title={title} count={items.length} tone={tone} />
      <ul>
        {items.map((task) => (
          <li key={`${task.accountId}/${task.id}`} className="hover:bg-muted flex items-center gap-2 px-3 py-1.5">
            <Checkbox checked={task.completed} onCheckedChange={(v) => v === true && void onDone(task)} aria-label={t("完成")} />
            <ListDot color={calendarColor(calendars, task.accountId, task.calendarId)} />
            <button
              type="button"
              className={cn("min-w-0 flex-1 truncate text-left text-sm", task.completed && "text-muted-foreground line-through")}
              onClick={() => onOpen(task)}
            >
              {task.title || t("(无标题)")}
            </button>
            <TaskMeta task={task} now={now} />
          </li>
        ))}
      </ul>
    </div>
  );
}
