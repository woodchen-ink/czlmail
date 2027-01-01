"use client";

import { t, tContext } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useMemo, useState } from "react";
import { Kanban, List, Loader2, Plus } from "lucide-react";
import { toast } from "sonner";

import { CalendarDialog, DeleteCalendarDialog } from "@/components/calendar/calendar-dialog";
import { calendarKey } from "@/components/calendar/calendar-utils";
import { MobileNavButton, PaneLayout } from "@/components/pane-layout";
import { TaskBoard } from "@/components/todo/task-board";
import { TaskEditor } from "@/components/todo/task-editor";
import { FlaggedEmails, TaskListView } from "@/components/todo/task-list";
import { inScope, movedTo, type BoardColumn, type TodoScope } from "@/components/todo/todo-model";
import { TodoSidebar } from "@/components/todo/todo-sidebar";
import { Input } from "@/components/ui/input";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { supports } from "@/lib/account-features";
import { listen, requestOpenEmail, send, takePendingOpenTask } from "@/lib/app-bus";
import { useMessageMarksState } from "@/lib/message-tags";
import { MobilePage } from "@/components/mobile-page";
import { useCompact } from "@/lib/use-compact";
import {
  Events,
  api,
  errorMessage,
  onEvent,
  type Account,
  type Calendar,
  type EmailSummary,
  type PIMChange,
  type TaskItem,
} from "@/lib/api";
import { main } from "@/wailsjs/go/models";

/** 向服务端补查旗标邮件的最短间隔: 每次切到待办都让每个账号查一遍太浪费。 */
const REFRESH_EVERY = 5 * 60 * 1000;
let lastRefresh = 0;

type Layout = "list" | "board";
/** 列表 / 看板只记在本机 (跟着屏幕大小走, 不同步)。 */
const LAYOUT_KEY = "czlmail.todo.layout";

function readLayout(): Layout {
  try {
    return localStorage.getItem(LAYOUT_KEY) === "board" ? "board" : "list";
  } catch {
    return "list";
  }
}

const sameTask = (a: TaskItem, b: { accountId: string; id: string }) => a.accountId === b.accountId && a.id === b.id;

/**
 * 待办模块: 任务 (存在日历里的 Task, 「清单」即日历, 与 Bulwark 及 CalDAV 客户端互通) 与打了待办旗标的邮件
 * (设置 → 标签开了「用旗标标记待办」时)。左侧是清单, 右侧可切换列表 (按截止时间分组) 与看板 (按状态分列)。
 * 到期提醒在后端 (rust-core/src/app/reminders.rs)。
 */
export function TodoShell({ active }: { active: boolean }) {
  useI18n();
  const compact = useCompact();
  const { taskFlags } = useMessageMarksState();
  const [tasks, setTasks] = useState<TaskItem[]>([]);
  const [emails, setEmails] = useState<EmailSummary[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [chosen, setChosen] = useState<TodoScope>({ kind: "all" });
  // 模块首次打开才挂载, 预渲染时不渲染它, 可以直接读 localStorage。
  const [layout, setLayoutState] = useState<Layout>(readLayout);
  const [drawer, setDrawer] = useState(false);
  const [quick, setQuick] = useState("");
  const [loading, setLoading] = useState(false);
  const [editing, setEditing] = useState<TaskItem | null>(null);
  const [listDialog, setListDialog] = useState<{ accountId: string; calendar?: Calendar } | null>(null);
  const [deleteList, setDeleteList] = useState<Calendar | null>(null);
  // 分组按此刻判断「已过期 / 今天」: 模块开着时每分钟重算一次, 过了截止时间的任务挪到「已过期」。
  const [now, setNow] = useState(() => new Date());

  function setLayout(next: Layout) {
    setLayoutState(next);
    try {
      localStorage.setItem(LAYOUT_KEY, next);
    } catch {
      // 存不下只影响下次打开。
    }
  }

  function setScope(next: TodoScope) {
    setChosen(next);
    setDrawer(false);
  }

  const writable = useMemo(
    () => calendars.filter((c) => !c.myRights || c.myRights.mayWriteAll || c.myRights.mayWriteOwn),
    [calendars],
  );
  // 侧栏列出可写的日历与里面有任务的只读日历; 只读日历里没有任务时列出来也没用。
  const lists = useMemo(() => {
    const withTasks = new Set(tasks.map((x) => calendarKey(x.accountId, x.calendarId)));
    return calendars.filter((c) => writable.includes(c) || withTasks.has(calendarKey(c.accountId, c.id)));
  }, [calendars, writable, tasks]);
  const chosenList = chosen.kind === "list" ? calendars.find((c) => calendarKey(c.accountId, c.id) === chosen.key) : undefined;
  // 选中的清单被删掉 (这里或别的设备)、关了待办旗标时回到「全部」; 日历还没读回来时先照选中的显示。
  const fallback = (chosen.kind === "list" && calendars.length > 0 && !chosenList) || (chosen.kind === "emails" && !taskFlags);
  const scope: TodoScope = useMemo(() => (fallback ? { kind: "all" } : chosen), [fallback, chosen]);
  const scopedList = scope.kind === "list" ? chosenList : undefined;
  const target =
    (scopedList && writable.includes(scopedList) ? scopedList : undefined) ||
    writable.find((c) => c.isDefault) ||
    writable[0];

  const loadTasks = useCallback(async (): Promise<TaskItem[] | null> => {
    try {
      const [items, accs, cals] = await Promise.all([api.listTasks(), api.listAccounts(), api.listCalendars()]);
      const accList = (accs ?? []).filter((a) => supports(a, "calendars"));
      const byId = new Set(accList.map((a) => a.id));
      setTasks(items ?? []);
      setAccounts(accList);
      setCalendars((cals ?? []).filter((c) => byId.has(c.accountId)));
      return items ?? [];
    } catch (err) {
      toast.error(errorMessage(err));
      return null;
    }
  }, []);

  const loadEmails = useCallback(async () => {
    try {
      setEmails((await api.listTodoEmails()) ?? []);
    } catch {
      /* 缓存读不出时旗标邮件留空, 任务照常。 */
    }
  }, []);

  // 打开模块时读一次本地, 再让各账号服务端补查旗标邮件 (本机只缓存最近的邮件)。
  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    void (async () => {
      setLoading(true);
      await loadTasks();
      if (taskFlags) {
        await loadEmails();
        if (Date.now() - lastRefresh > REFRESH_EVERY) {
          lastRefresh = Date.now();
          await api.refreshTodoEmails().catch(() => {});
          if (!cancelled) await loadEmails();
        }
      }
      if (!cancelled) setLoading(false);
    })();
    return () => {
      cancelled = true;
    };
  }, [active, taskFlags, loadTasks, loadEmails]);

  useEffect(() => {
    const offPim = onEvent(Events.pimChanged, (c: PIMChange) => {
      if (c.type === "" || c.type === "CalendarEvent" || c.type === "Calendar") void loadTasks();
    });
    // 同步时 mail:changed 一轮会来好几次, 合并成一次本地查询。
    let timer: ReturnType<typeof setTimeout> | undefined;
    const offMail = onEvent(Events.mailChanged, () => {
      if (!taskFlags) return;
      clearTimeout(timer);
      timer = setTimeout(() => void loadEmails(), 500);
    });
    return () => {
      offPim();
      offMail();
      clearTimeout(timer);
    };
  }, [taskFlags, loadTasks, loadEmails]);

  useEffect(() => {
    if (!active) return;
    const id = setInterval(() => setNow(new Date()), 60_000);
    return () => clearInterval(id);
  }, [active]);

  // 点了任务提醒: 重新读一遍任务再打开它; 找不到 (已被删除) 时提示, 不留着等以后突然弹出来。
  const openRequested = useCallback(
    async (want: { accountId: string; id: string }) => {
      const items = await loadTasks();
      const found = items?.find((x) => sameTask(x, want));
      if (found) setEditing(found);
      else if (items) toast.error(t("找不到这个任务，可能已被删除"));
    },
    [loadTasks],
  );

  // 冷启动时请求早于挂载, 先取走排队的那一个。
  useEffect(() => {
    const pending = takePendingOpenTask();
    const timer = pending ? setTimeout(() => void openRequested(pending), 0) : undefined;
    const off = listen("openTask", (d) => {
      takePendingOpenTask();
      void openRequested(d);
    });
    return () => {
      clearTimeout(timer);
      off();
    };
  }, [openRequested]);

  const scoped = useMemo(() => tasks.filter((x) => inScope(x, scope)), [tasks, scope]);
  const openCounts = useMemo(() => {
    const m = new Map<string, number>();
    for (const x of tasks) {
      if (x.completed) continue;
      const key = calendarKey(x.accountId, x.calendarId);
      m.set(key, (m.get(key) ?? 0) + 1);
    }
    return m;
  }, [tasks]);
  const totalOpen = useMemo(() => tasks.filter((x) => !x.completed).length, [tasks]);

  async function addQuick() {
    const title = quick.trim();
    if (!title || !target) return;
    setQuick("");
    try {
      await api.saveTask(
        main.TaskInput.createFrom({
          accountId: target.accountId,
          id: "",
          calendarId: target.id,
          title,
          description: "",
          due: "",
          dueAllDay: false,
          priority: 0,
          completed: false,
          progress: "",
        }),
      );
      void loadTasks();
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  /** 先改界面, 请求失败时提示并重读。编辑栏开着同一个任务时跟着改, 否则之后点保存会把状态改回去。 */
  async function changeProgress(task: TaskItem, column: BoardColumn) {
    const next = movedTo(task, column);
    setTasks((prev) => prev.map((x) => (sameTask(x, task) ? next : x)));
    setEditing((cur) => (cur && sameTask(cur, task) ? { ...cur, progress: next.progress, completed: next.completed } : cur));
    try {
      await api.setTaskProgress(task.accountId, task.id, column);
    } catch (err) {
      toast.error(errorMessage(err));
      void loadTasks();
    }
  }

  function toggleTask(task: TaskItem, done: boolean) {
    void changeProgress(task, done ? "completed" : "needs-action");
  }

  async function completeEmail(e: EmailSummary) {
    setEmails((prev) => prev.filter((x) => !(x.accountId === e.accountId && x.id === e.id)));
    try {
      await api.setTaskFlag(e.accountId, [e.id], "completed");
    } catch (err) {
      toast.error(errorMessage(err));
      void loadEmails();
    }
  }

  function openEmail(e: EmailSummary) {
    send("navigate", { module: "mail" });
    requestOpenEmail({ accountId: e.accountId, emailId: e.id });
  }

  const actions = { calendars, editing, now, onOpen: setEditing, onToggle: toggleTask };
  const title =
    scope.kind === "emails" ? t("旗标邮件") : scope.kind === "list" ? (scopedList?.name ?? "") : tContext("module", "待办");
  const showBoard = layout === "board" && scope.kind !== "emails";
  const empty =
    scope.kind === "emails"
      ? emails.length === 0
      : scoped.length === 0 && (scope.kind === "list" || !taskFlags || emails.length === 0);

  const sidebar = (
    <TodoSidebar
      scope={scope}
      onScope={setScope}
      accounts={accounts}
      lists={lists}
      calendars={calendars}
      openCounts={openCounts}
      totalOpen={totalOpen}
      emailCount={taskFlags ? emails.length : null}
      onCreateList={(accountId) => setListDialog({ accountId })}
      onEditList={(c) => setListDialog({ accountId: c.accountId, calendar: c })}
      onDeleteList={setDeleteList}
    />
  );

  const content = (
    <div className="flex min-w-0 flex-1 flex-col">
      <header className="titlebar border-border flex h-11 shrink-0 items-center gap-2 border-b px-4 max-md:h-14 max-md:gap-1 max-md:pr-3 max-md:pl-1.5">
        <MobileNavButton kind="menu" />
        <h2 className="min-w-0 truncate text-base font-semibold max-md:text-lg">{title}</h2>
        {loading && <Loader2 className="text-muted-foreground size-4 shrink-0 animate-spin" />}
        {scope.kind !== "emails" && (
          <ToggleGroup
            type="single"
            variant="outline"
            size="sm"
            value={layout}
            onValueChange={(v) => v && setLayout(v as Layout)}
            className="ml-auto"
          >
            <ToggleGroupItem value="list" aria-label={t("列表")} title={t("列表")}>
              <List className="size-4" />
            </ToggleGroupItem>
            <ToggleGroupItem value="board" aria-label={t("看板")} title={t("看板")}>
              <Kanban className="size-4" />
            </ToggleGroupItem>
          </ToggleGroup>
        )}
      </header>
      {scope.kind !== "emails" && (
        <form
          className="border-border flex shrink-0 items-center gap-2 border-b px-4 py-1.5"
          onSubmit={(e) => {
            e.preventDefault();
            void addQuick();
          }}
        >
          <Plus className="text-muted-foreground size-4 shrink-0" />
          <Input
            value={quick}
            onChange={(e) => setQuick(e.target.value)}
            placeholder={target ? t("添加任务到「{0}」，回车保存", target.name) : t("没有可写入的日历")}
            disabled={!target}
            className="h-8 border-0 bg-transparent px-0 shadow-none focus-visible:ring-0"
          />
        </form>
      )}
      {empty && !loading ? (
        <p className="text-muted-foreground px-6 py-12 text-center text-sm leading-relaxed">
          {scope.kind === "emails" ? t("还没有打了旗标的邮件。给邮件打上旗标，它会出现在这里。") : t("这里还没有待办。")}
          {scope.kind === "all" && !taskFlags && (
            <>
              <br />
              {t("在设置 → 标签里打开「用旗标标记待办」后，打了旗标的邮件也会列在这里。")}
            </>
          )}
        </p>
      ) : showBoard ? (
        <div className="min-h-0 flex-1">
          <TaskBoard tasks={scoped} showList={scope.kind === "all"} onMove={changeProgress} {...actions} />
        </div>
      ) : (
        <div className="czl-scroll min-h-0 flex-1 overflow-y-auto pb-6">
          {scope.kind === "emails" ? (
            <FlaggedEmails emails={emails} onOpen={openEmail} onComplete={completeEmail} />
          ) : (
            <TaskListView
              tasks={scoped}
              emails={scope.kind === "all" && taskFlags ? emails : null}
              onOpenEmail={openEmail}
              onCompleteEmail={completeEmail}
              {...actions}
            />
          )}
        </div>
      )}
    </div>
  );

  const editor = editing && (
    <TaskEditor
      key={`${editing.accountId}/${editing.id}`}
      task={editing}
      calendars={writable}
      onClose={() => setEditing(null)}
      onSaved={() => {
        setEditing(null);
        void loadTasks();
      }}
    />
  );

  // 窄屏: 编辑时占满, 关掉回到列表。
  const detail = compact ? (
    <div className="bg-background flex h-full min-h-0">
      {content}
      <MobilePage open={!!editor} from="up" onBack={() => setEditing(null)}>
        <div className="min-h-0 flex-1">{editor}</div>
      </MobilePage>
    </div>
  ) : (
    <div className="bg-background flex h-full min-h-0">
      {content}
      {editor && <aside className="border-border bg-card w-[380px] max-w-[50%] shrink-0 border-l">{editor}</aside>}
    </div>
  );

  return (
    <>
      <PaneLayout
        id="todo"
        sidebar={sidebar}
        detail={detail}
        sidebarWidth={220}
        mobilePane={drawer ? "sidebar" : "detail"}
        onMobilePaneChange={(p) => setDrawer(p === "sidebar")}
        ownMobileNav
      />
      <CalendarDialog
        kind="list"
        target={listDialog}
        onClose={() => setListDialog(null)}
        onSaved={async (id) => {
          // 新建的清单读回来后直接选中; 改名不动选中。
          const created = listDialog && !listDialog.calendar && id ? calendarKey(listDialog.accountId, id) : "";
          await loadTasks();
          if (created) setScope({ kind: "list", key: created });
        }}
      />
      <DeleteCalendarDialog
        kind="list"
        calendar={deleteList}
        onClose={() => setDeleteList(null)}
        onDeleted={() => void loadTasks()}
      />
    </>
  );
}
