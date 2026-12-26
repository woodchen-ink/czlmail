"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useMemo, useState } from "react";
import { MapPin, Plus } from "lucide-react";

import { calendarKey, coversDay, occEnd, occStart, occurrenceColor, occurrenceKey } from "@/components/calendar/calendar-utils";
import { MiniMonth } from "@/components/calendar/mini-month";
import { SectionFrame } from "@/components/side-panel/section-frame";
import { Button } from "@/components/ui/button";
import { supports } from "@/lib/account-features";
import { Events, api, onEvent, type Calendar, type EventOccurrence, type PIMChange } from "@/lib/api";
import { requestCalendarOpen, type Module } from "@/lib/app-bus";
import { addDays, dayTitle, hm, monthGrid, sameDay, startOfDay, startOfMonth, toDateInput, toRFC3339 } from "@/lib/date";
import { cn } from "@/lib/utils";

/** 与日历模块共用的「隐藏的日历」记录, 面板里也不显示它们。 */
const HIDDEN_KEY = "czlmail.calendar.hidden";
/** 议程列出的天数 (含起始那天)。 */
const AGENDA_DAYS = 7;

function readHidden(): Set<string> {
  try {
    const raw = localStorage.getItem(HIDDEN_KEY);
    return new Set(raw ? (JSON.parse(raw) as string[]) : []);
  } catch {
    return new Set();
  }
}

/**
 * 右侧面板的日历部分: 小月历 (有日程的日子打点) 和从今天 (或月历里点的那天) 起一周的议程。
 * 两部分共用同一份日程; 点日程在日历模块里打开, 「+」新建。
 */
export function CalendarSections({
  module,
  showMonth,
  showAgenda,
  agendaCollapsed,
}: {
  module: Module;
  showMonth: boolean;
  showAgenda: boolean;
  agendaCollapsed: boolean;
}) {
  useI18n();
  const [now, setNow] = useState(() => new Date());
  const today = startOfDay(now);
  const todayKey = toDateInput(today);
  const [anchor, setAnchor] = useState(today);
  const [month, setMonth] = useState(() => startOfMonth(today));
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [events, setEvents] = useState<EventOccurrence[]>([]);

  // 每分钟刷新「现在」「N 分钟后」; 过了零点, 还停在昨天的议程跟着换到今天。
  useEffect(() => {
    const timer = setInterval(() => setNow(new Date()), 60 * 1000);
    return () => clearInterval(timer);
  }, []);
  const [shownToday, setShownToday] = useState(todayKey);
  if (shownToday !== todayKey) {
    if (sameDay(anchor, addDays(today, -1))) setAnchor(today);
    setShownToday(todayKey);
  }

  const range = useMemo(() => {
    const grid = monthGrid(month);
    const gridEnd = addDays(grid[grid.length - 1], 1);
    const agendaEnd = addDays(anchor, AGENDA_DAYS);
    return {
      from: anchor < grid[0] ? anchor : grid[0],
      to: agendaEnd > gridEnd ? agendaEnd : gridEnd,
    };
  }, [month, anchor]);

  // 读取函数只返回数据, 由调用方放进状态 (effect 里同步 setState 会多渲染一轮)。
  const fetchCalendars = useCallback(async (): Promise<Calendar[] | null> => {
    try {
      const [accs, cals] = await Promise.all([api.listAccounts(), api.listCalendars()]);
      const byId = new Map((accs ?? []).map((a) => [a.id, a]));
      return (cals ?? []).filter((c) => supports(byId.get(c.accountId), "calendars"));
    } catch {
      // 面板是附带的, 读不到时只是空着, 不打扰别的模块。
      return null;
    }
  }, []);

  const fetchEvents = useCallback(async (): Promise<EventOccurrence[]> => {
    try {
      const list = (await api.listEvents(toRFC3339(range.from), toRFC3339(range.to))) ?? [];
      const hidden = readHidden();
      return list.filter((o) => !(o.calendarIds ?? []).every((id) => hidden.has(calendarKey(o.accountId, id))));
    } catch {
      return [];
    }
  }, [range]);

  // 换模块时也重读日程: 可能刚在日历模块里隐藏或显示了某个日历。
  useEffect(() => {
    let live = true;
    const calendars = () => void fetchCalendars().then((c) => live && c && setCalendars(c));
    const events = () => void fetchEvents().then((list) => live && setEvents(list));
    calendars();
    events();
    const offChanged = onEvent(Events.pimChanged, (c: PIMChange) => {
      if (c.type === "" || c.type === "Calendar") calendars();
      if (c.type === "" || c.type === "CalendarEvent") events();
    });
    const offAccounts = onEvent(Events.accountsChanged, () => {
      calendars();
      events();
    });
    return () => {
      live = false;
      offChanged();
      offAccounts();
    };
  }, [fetchCalendars, fetchEvents, module]);

  const busyDays = useMemo(() => {
    const set = new Set<string>();
    for (const o of events) {
      // 跨天的全天事件每天都打点。
      const end = o.allDay ? new Date(o.end) : occEnd(o);
      for (let d = startOfDay(occStart(o)); d < end; d = addDays(d, 1)) set.add(toDateInput(d));
    }
    return set;
  }, [events]);

  const agenda = useMemo(() => {
    const days: { day: Date; list: EventOccurrence[] }[] = [];
    for (let i = 0; i < AGENDA_DAYS; i++) {
      const day = addDays(anchor, i);
      const list = events
        .filter((o) => coversDay(o, day))
        .sort((a, b) => Number(b.allDay) - Number(a.allDay) || +occStart(a) - +occStart(b));
      if (list.length > 0 || i === 0) days.push({ day, list });
    }
    return days;
  }, [events, anchor]);

  function pickDay(d: Date) {
    setAnchor(startOfDay(d));
    // 日历模块里没有议程, 点日期就让日历跳过去。
    if (module === "calendar") requestCalendarOpen({ day: toDateInput(d) });
  }

  function openOccurrence(o: EventOccurrence) {
    requestCalendarOpen({
      day: toDateInput(occStart(o)),
      target: {
        kind: "edit",
        accountId: o.accountId,
        eventId: o.eventId,
        recurrenceId: o.recurrenceId,
        occurrenceStart: o.recurrenceId ? String(o.start) : undefined,
      },
    });
  }

  function createEvent() {
    // 今天: 下一个整点; 别的日子: 9 点。
    const start = sameDay(anchor, today)
      ? new Date(now.getFullYear(), now.getMonth(), now.getDate(), now.getHours() + 1)
      : new Date(anchor.getFullYear(), anchor.getMonth(), anchor.getDate(), 9);
    const end = new Date(start.getTime() + 60 * 60 * 1000);
    requestCalendarOpen({ day: toDateInput(start), target: { kind: "new", start: start.toISOString(), end: end.toISOString(), allDay: false } });
  }

  return (
    <>
      {showMonth && (
        <div className="border-border shrink-0 border-t pt-2 pb-2 first:border-t-0">
          <MiniMonth selected={anchor} busyDays={busyDays} onSelect={pickDay} onMonthChange={setMonth} />
        </div>
      )}
      {showAgenda && (
        <SectionFrame
          section="agenda"
          title={t("议程")}
          collapsed={agendaCollapsed}
          actions={
            <>
              {!sameDay(anchor, today) && (
                <Button variant="ghost" size="sm" className="h-7 px-2 text-xs" onClick={() => setAnchor(today)}>
                  {t("今天")}
                </Button>
              )}
              <Button variant="ghost" size="icon" className="size-7" title={t("新建日程")} aria-label={t("新建日程")} onClick={createEvent}>
                <Plus className="size-4" />
              </Button>
            </>
          }
        >
          <div className="flex flex-col gap-3 px-3 pt-1 pb-3">
            {agenda.map(({ day, list }) => (
              <div key={toDateInput(day)} className="flex flex-col gap-0.5">
                <h3 className={cn("text-muted-foreground text-xs font-medium", sameDay(day, today) && "text-foreground")}>
                  {relativeDay(day, today)}
                </h3>
                {list.length === 0 ? (
                  <p className="text-muted-foreground py-1 text-sm">{t("这天没有日程")}</p>
                ) : (
                  <ul className="flex flex-col">
                    {list.map((o) => (
                      <AgendaRow
                        key={occurrenceKey(o) + toDateInput(day)}
                        occurrence={o}
                        color={occurrenceColor(calendars, o)}
                        now={now}
                        onOpen={() => openOccurrence(o)}
                      />
                    ))}
                  </ul>
                )}
              </div>
            ))}
          </div>
        </SectionFrame>
      )}
    </>
  );
}

function relativeDay(day: Date, today: Date): string {
  if (sameDay(day, today)) return `${t("今天")} · ${dayTitle(day)}`;
  if (sameDay(day, addDays(today, 1))) return `${t("明天")} · ${dayTitle(day)}`;
  return dayTitle(day);
}

function AgendaRow({
  occurrence: o,
  color,
  now,
  onOpen,
}: {
  occurrence: EventOccurrence;
  color: string;
  now: Date;
  onOpen: () => void;
}) {
  useI18n();
  const start = occStart(o);
  const end = o.allDay ? new Date(o.end) : occEnd(o);
  const past = end <= now;
  const ongoing = !o.allDay && start <= now && now < end;
  const minutes = Math.round((+start - +now) / 60000);
  const soon = !o.allDay && minutes > 0 && minutes <= 60;

  return (
    <li>
      <button
        type="button"
        onClick={onOpen}
        className={cn(
          "hover:bg-muted -mx-1.5 flex w-[calc(100%+0.75rem)] items-stretch gap-2.5 rounded-md px-1.5 py-1.5 text-left",
          ongoing && "bg-muted",
          past && "opacity-55",
        )}
      >
        <span className="w-[3px] shrink-0 rounded-full" style={{ background: color }} />
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-sm font-medium">{o.title || t("(无标题)")}</span>
          <span className="text-muted-foreground flex min-w-0 items-center gap-1.5 text-xs tabular-nums">
            <span className="shrink-0">{o.allDay ? t("全天") : `${hm(start)} – ${hm(end)}`}</span>
            {o.location && (
              <span className="flex min-w-0 items-center gap-0.5 truncate">
                <MapPin className="size-3 shrink-0" />
                <span className="truncate">{o.location}</span>
              </span>
            )}
          </span>
        </span>
        {(ongoing || soon) && (
          <span className="text-accent-strong shrink-0 self-start pt-0.5 text-[11px] font-medium whitespace-nowrap">
            {ongoing ? t("现在") : t("{0} 分钟后", minutes)}
          </span>
        )}
      </button>
    </li>
  );
}
