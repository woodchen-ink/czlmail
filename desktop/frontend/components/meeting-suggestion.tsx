"use client";

/**
 * 邮件里识别出的日程，类似 Outlook 的「建议的会议」：邮件提到带日期与时间的会议时，正文上方的卡片显示
 * 时间、参与者与地点，提示与日历里已有安排的冲突，并可加入日历。识别在本机由 lib/meeting-parse 完成，
 * 不用 AI，不外发。可在 设置 → 阅读 关闭（`meetingSuggestions`）。
 *
 * 带 .ics 邀请的邮件在服务器能解析时显示邀请横幅（接受 / 暂定 / 拒绝）；解析不了时（该账号没有日历、
 * 经网关的账号、.eml 文件）卡片改从 .ics 文件取日程，仍可加入日历。
 *
 * 邮件里提到的人只写进日程说明：加成参加者的话服务器会给他们发邀请。
 */

import { dateLocale, t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { AlertTriangle, CalendarPlus, Check, Loader2, MapPin, Pencil, Users, Video, X } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Events, api, blobUrl, errorMessage, onEvent, type Calendar, type EmailDetail, type EventOccurrence } from "@/lib/api";
import { useAccounts } from "@/lib/account-features";
import { requestCalendarOpen } from "@/lib/app-bus";
import { hm, toDateInput, toLocalDateTime, toRFC3339 } from "@/lib/date";
import { htmlToText } from "@/lib/html";
import { findEvent, findEventInIcs, withoutQuotedHtml, type FoundEvent } from "@/lib/meeting-parse";
import { hasInvite, inviteAttachment, loadInvite } from "@/components/email-banners";
import { main } from "@/wailsjs/go/models";

// ---- 设置开关 ----------------------------------------------------------------------------

let suggestionsOn: boolean | undefined;
const settingListeners = new Set<() => void>();
let settingWatched = false;

function reloadSetting() {
  api
    .getSettings()
    .then((s) => {
      suggestionsOn = s?.meetingSuggestions !== false;
      settingListeners.forEach((l) => l());
    })
    .catch(() => {});
}

function watchSetting(listener: () => void) {
  settingListeners.add(listener);
  if (!settingWatched) {
    settingWatched = true;
    reloadSetting();
    onEvent(Events.settingsChanged, reloadSetting);
  }
  return () => settingListeners.delete(listener);
}

/** 设置 → 阅读「识别邮件里的日程」; 读到之前按关处理, 卡片本来也要等日历查询完才出现。 */
function useSuggestionsOn(): boolean {
  return useSyncExternalStore(watchSetting, () => suggestionsOn ?? false, () => false);
}

// ---- 卡片 --------------------------------------------------------------------------------

/** 本次运行里关掉的卡片与加过的日程，切回这封邮件时保持原样。 */
const handled = new Map<string, "dismissed" | { accountId: string; eventId: string }>();
const HANDLED_MAX = 200;

function remember(key: string, state: "dismissed" | { accountId: string; eventId: string }) {
  handled.delete(key);
  handled.set(key, state);
  if (handled.size > HANDLED_MAX) handled.delete(handled.keys().next().value!);
}

/** 「11.12.」式不带空格的日期，带星期；不是今年时带年份。 */
function dayLabel(d: Date): string {
  const opts: Intl.DateTimeFormatOptions = { weekday: "short", day: "numeric", month: "numeric" };
  if (d.getFullYear() !== new Date().getFullYear()) opts.year = "numeric";
  return new Intl.DateTimeFormat(dateLocale(), opts).format(d).replace(/(\d)\.\s+(?=\d)/g, "$1.");
}

function whenLabel(e: FoundEvent): string {
  const { start, end } = e;
  if (e.allDay) {
    const last = new Date(end.getTime() - 86400000);
    return last > start ? `${dayLabel(start)} – ${dayLabel(last)}` : t("{0} 全天", dayLabel(start));
  }
  const sameDay = toDateInput(start) === toDateInput(end);
  return sameDay
    ? `${dayLabel(start)} ${hm(start)}–${hm(end)}`
    : `${dayLabel(start)} ${hm(start)} – ${dayLabel(end)} ${hm(end)}`;
}

function calendarKey(c: Calendar) {
  return `${c.accountId}/${c.id}`;
}

// 日历与发件人会把标题略作缩写或修饰（「Re:」、预订号…）。
function sameTitle(a: string, b: string): boolean {
  const x = a.trim().toLowerCase();
  const y = b.trim().toLowerCase();
  return !!x && !!y && (x === y || x.includes(y) || y.includes(x));
}

function senderOf(email: EmailDetail, ownAddresses: Set<string>): string {
  const from = email.from?.[0];
  if (!from || ownAddresses.has((from.email || "").toLowerCase())) return "";
  return from.name || from.email || "";
}

/**
 * 识别用的正文：HTML 里有引用容器时用去掉引用后的 HTML 转成的文字（纯文本版里引用不一定带 `>`，
 * 也没有容器可认）；没有引用的邮件照旧优先纯文本版，表格式的邀请转文字会把单元格粘在一起。
 */
function ownBodyText(email: EmailDetail): string {
  const html = email.bodyHtml ?? "";
  const own = html ? withoutQuotedHtml(html) : "";
  if (own !== html) return htmlToText(own);
  return email.bodyText || htmlToText(html);
}

/** 邮件正文提到的日程（草稿除外）。 */
function eventIn(email: EmailDetail, ownAddresses: Set<string>): FoundEvent | null {
  if (!email.bodyFetched || email.isDraft) return null;
  return findEvent({
    subject: email.subject ?? "",
    text: ownBodyText(email),
    sentAt: new Date(email.receivedAt),
    sender: senderOf(email, ownAddresses),
  });
}

/**
 * 读信人的地址：用户自己的，再加上邮件唯一的收件人（.eml 文件或身份里没有的别名），
 * 免得把读信人自己列成日历文件里的来宾。
 */
function readerAddresses(email: EmailDetail, ownAddresses: Set<string>): Set<string> {
  const to = email.to ?? [];
  if (to.length !== 1 || (email.cc ?? []).length || !senderOf(email, ownAddresses)) return ownAddresses;
  const only = (to[0].email || "").toLowerCase();
  return only && !ownAddresses.has(only) ? new Set([...ownAddresses, only]) : ownAddresses;
}

/**
 * 带 .ics 文件的邮件：检查中为 undefined，邀请横幅已覆盖为 null，否则是文件里的日程（读不了文件时用正文识别的）。
 * 请求只跟着附件走：自己的地址稍后才读到时只重新解析，不重复请求。
 */
function useInviteEvent(
  enabled: boolean,
  accountId: string,
  email: EmailDetail,
  ownAddresses: Set<string>,
  fromText: FoundEvent | null,
) {
  const invite = enabled && email.bodyFetched && !email.isDraft && hasInvite(email);
  const file = invite ? inviteAttachment(email) : undefined;
  const url = file ? blobUrl(accountId, file) : "";
  // text 为 null: 邀请横幅已覆盖; "": 文件读不到。
  const [ics, setIcs] = useState<{ url: string; text: string | null }>();
  useEffect(() => {
    if (!url) return;
    let cancelled = false;
    (async () => {
      if (await loadInvite(accountId, email.id).catch(() => null)) return null;
      try {
        const res = await fetch(url);
        return res.ok ? await res.text() : "";
      } catch {
        return "";
      }
    })().then((text) => !cancelled && setIcs({ url, text }));
    return () => {
      cancelled = true;
    };
  }, [accountId, email.id, url]);
  const fromFile = useMemo(
    () => (ics?.text ? findEventInIcs(ics.text, senderOf(email, ownAddresses), readerAddresses(email, ownAddresses)) : null),
    [ics, email, ownAddresses],
  );
  if (!invite) return fromText;
  if (!url) return fromText;
  if (ics?.url !== url) return undefined;
  if (ics.text === null) return null;
  return fromFile ?? fromText;
}

/** 正文上方的日程卡片。挂载时带 key={email.id}。写回复时盖在上面的原邮件（reference）里不要挂。 */
export function MeetingCard({
  accountId,
  email,
  ownAddresses,
}: {
  accountId: string;
  email: EmailDetail;
  ownAddresses: Set<string>;
}) {
  useI18n();
  const key = `${accountId}/${email.id}`;
  const enabled = useSuggestionsOn();
  const fromText = useMemo(() => (enabled ? eventIn(email, ownAddresses) : null), [enabled, email, ownAddresses]);
  const event = useInviteEvent(enabled, accountId, email, ownAddresses, fromText) ?? null;
  const accounts = useAccounts();
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [target, setTarget] = useState("");
  const [clashes, setClashes] = useState<EventOccurrence[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [state, setState] = useState(() => handled.get(key));
  // 之前从这张卡片加过：已在日历里，不再提供。
  const [addedBefore] = useState(() => typeof handled.get(key) === "object");
  const [now] = useState(() => Date.now());
  // 同 Outlook，已经结束的日程不提供。
  const past = !!event && event.end.getTime() < now;
  const offer = !!event && !past && !addedBefore;
  // 等日历查完再显示，已在日历里的日程不会闪一下。
  const [checked, setChecked] = useState(false);

  // 可加入的日历：先邮件所在账号的，再个人账号的。
  useEffect(() => {
    if (!event || !offer) return;
    let cancelled = false;
    api
      .listCalendars()
      .then((list) => {
        if (cancelled) return;
        const writable = (list ?? []).filter((c) => !c.myRights || c.myRights.mayWriteAll || c.myRights.mayWriteOwn);
        setCalendars(writable);
        const personal = new Set((accounts ?? []).filter((a) => a.isPersonal).map((a) => a.id));
        const pick =
          writable.find((c) => c.accountId === accountId && c.isDefault) ??
          writable.find((c) => personal.has(c.accountId) && c.isDefault) ??
          writable.find((c) => c.isDefault) ??
          writable[0];
        setTarget((cur) => cur || (pick ? calendarKey(pick) : ""));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [event, offer, accountId, accounts]);

  // 那段时间日历里还有什么（以及这个日程是否已经在了）。
  useEffect(() => {
    if (!event || !offer) return;
    let cancelled = false;
    api
      .listEvents(toRFC3339(event.start), toRFC3339(event.end))
      .then((list) => {
        if (cancelled) return;
        setClashes((list ?? []).filter((o) => o.status !== "cancelled" && (event.allDay || !o.allDay)));
        setChecked(true);
      })
      .catch(() => {
        if (cancelled) return;
        setClashes(null);
        setChecked(true);
      });
    return () => {
      cancelled = true;
    };
  }, [event, offer, state]);

  if (!event || !offer || !checked || state === "dismissed") return null;
  const added = state ?? null;
  const title = event.title || email.subject || t("(无标题)");

  const sameEvent = (clashes ?? []).find(
    (o) =>
      new Date(o.start).getTime() === event.start.getTime() &&
      (!!added || sameTitle(o.title, title)),
  );
  // 已在日历里（接受过邀请、手动或在别的设备上加过）：不再提供。
  if (sameEvent && !added) return null;
  const others = (clashes ?? []).filter((o) => o !== sameEvent && !(added && o.eventId === added.eventId));

  const description = [
    t("来自邮件：{0}", email.subject || t("(无标题)")),
    email.from?.[0] ? t("发件人：{0}", email.from[0].name || email.from[0].email) : "",
    event.people.length > 1 ? t("参与者：{0}", event.people.join(", ")) : "",
  ]
    .filter(Boolean)
    .join("\n");

  function settle(next: "dismissed" | { accountId: string; eventId: string }) {
    remember(key, next);
    setState(next);
  }

  async function add() {
    if (!event || !target || busy) return;
    const [acc, cal] = target.split("/");
    setBusy(true);
    try {
      const eventId = await api.saveEvent(
        main.EventInput.createFrom({
          accountId: acc,
          id: "",
          calendarId: cal,
          title,
          description,
          location: event.location,
          virtualLocation: event.virtualLocation,
          start: toLocalDateTime(event.start),
          end: toLocalDateTime(event.end),
          allDay: event.allDay,
          timeZone: event.timeZone,
          recurrence: null,
          alertMinutes: event.allDay ? [] : [15],
          scope: "",
          recurrenceId: "",
          attendees: null,
        }),
      );
      toast.success(t("已加入日历"));
      settle({ accountId: acc, eventId });
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  function edit() {
    if (!event) return;
    requestCalendarOpen({
      day: toDateInput(event.start),
      target: {
        kind: "new",
        start: event.start.toISOString(),
        end: event.end.toISOString(),
        allDay: event.allDay,
        prefill: {
          title,
          location: event.location,
          virtualLocation: event.virtualLocation,
          description,
          timeZone: event.timeZone,
          calendar: target,
        },
      },
    });
  }

  function show(acc: string, eventId: string) {
    if (!event) return;
    requestCalendarOpen({ day: toDateInput(event.start), target: { kind: "edit", accountId: acc, eventId, recurrenceId: "" } });
  }

  return (
    <div className="border-border bg-secondary flex flex-col gap-2 rounded-md border px-4 py-3 text-sm">
      <div className="flex items-start gap-3">
        <CalendarPlus className="text-accent mt-0.5 size-5 shrink-0" />
        <div className="min-w-0 flex-1">
          <p className="text-muted-foreground text-xs">{t("在这封邮件里发现了一个日程")}</p>
          <p className="font-medium break-words">{title}</p>
        </div>
        <Button
          variant="ghost"
          size="icon"
          className="size-7 shrink-0"
          aria-label={t("关闭")}
          onClick={() => settle("dismissed")}
        >
          <X className="size-4" />
        </Button>
      </div>

      <dl className="ml-8 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
        <dt className="text-muted-foreground">{t("日程时间：")}</dt>
        <dd className="tabular-nums">
          {whenLabel(event)}
          {event.sourceTime && <span className="text-muted-foreground"> {t("（邮件里写的是 {0}）", event.sourceTime)}</span>}
        </dd>
        {event.people.length > 0 && (
          <>
            <dt className="text-muted-foreground">{t("日程参与者：")}</dt>
            <dd className="flex items-center gap-1.5">
              <Users className="text-muted-foreground size-3.5 shrink-0" />
              {event.people.join(", ")}
            </dd>
          </>
        )}
        {(event.location || event.virtualLocation) && (
          <>
            <dt className="text-muted-foreground">{t("日程地点：")}</dt>
            <dd className="flex min-w-0 flex-col gap-0.5">
              {event.location && (
                <span className="flex items-center gap-1.5">
                  <MapPin className="text-muted-foreground size-3.5 shrink-0" />
                  {event.location}
                </span>
              )}
              {event.virtualLocation && (
                <span className="flex min-w-0 items-center gap-1.5">
                  <Video className="text-muted-foreground size-3.5 shrink-0" />
                  <span className="truncate">{event.virtualLocation}</span>
                </span>
              )}
            </dd>
          </>
        )}
      </dl>

      <div className="text-muted-foreground ml-8 flex flex-col gap-0.5 text-xs">
        {added ? null : clashes === null ? null : others.length === 0 ? (
          <span>{t("这段时间日历里没有其他安排。")}</span>
        ) : null}
        {!added &&
          others.slice(0, 3).map((o) => (
            <span key={`${o.accountId}/${o.eventId}/${o.recurrenceId}`} className="text-foreground flex items-center gap-1.5">
              <AlertTriangle className="size-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
              {o.allDay
                ? t("与「{0}」冲突（全天）", o.title || t("(无标题)"))
                : t("与「{0}」冲突（{1}）", o.title || t("(无标题)"), `${hm(new Date(o.start))}–${hm(new Date(o.end))}`)}
            </span>
          ))}
      </div>

      <div className="ml-8 flex flex-wrap items-center gap-1.5">
        {added ? (
          <>
            <span className="flex items-center gap-1.5 text-xs">
              <Check className="size-3.5" />
              {t("已加入日历")}</span>
            <Button size="sm" variant="ghost" className="h-7" onClick={() => show(added.accountId, added.eventId)}>
              {t("在日历中查看")}</Button>
          </>
        ) : sameEvent ? (
          <Button size="sm" variant="outline" className="h-7" onClick={() => show(sameEvent.accountId, sameEvent.eventId)}>
            {t("在日历中查看")}</Button>
        ) : (
          <>
            {calendars.length > 1 && (
              <Select value={target} onValueChange={setTarget}>
                <SelectTrigger size="sm" className="h-7 w-auto max-w-56 min-w-32">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {calendars.map((c) => (
                    <SelectItem key={calendarKey(c)} value={calendarKey(c)}>
                      {c.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
            <Button size="sm" className="h-7" disabled={busy || !target} onClick={add}>
              {busy ? <Loader2 className="size-3.5 animate-spin" /> : <CalendarPlus className="size-3.5" />}
              {t("加入日历")}</Button>
            <Button size="sm" variant="ghost" className="h-7" disabled={busy} onClick={edit}>
              <Pencil className="size-3.5" />
              {t("编辑后加入…")}</Button>
          </>
        )}
      </div>
    </div>
  );
}
