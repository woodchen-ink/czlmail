"use client";

/**
 * Events found in a message, like Outlook's "Suggested Meetings": when a message mentions a
 * meeting with a date and time, a card above the body shows when, who and where, warns about
 * clashes with the user's calendar and adds the event. The message is read locally by
 * lib/meeting-parse — no AI, nothing leaves the computer.
 *
 * A message with an .ics invitation gets the invite banner (Accept / Maybe / Decline) when the
 * server can read the invitation. When it cannot (no calendar on that account, a gateway, an .eml
 * file), this card takes the event from the .ics file instead, so it can still be added.
 *
 * People named in the message go into the description only: as attendees the server would send
 * them invitations.
 */

import { dateLocale, t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, CalendarPlus, Check, Loader2, MapPin, Pencil, Users, Video, X } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { api, blobUrl, errorMessage, type Calendar, type EmailDetail, type EventOccurrence } from "@/lib/api";
import { useAccounts } from "@/lib/account-features";
import { requestCalendarOpen } from "@/lib/app-bus";
import { hm, toDateInput, toLocalDateTime, toRFC3339 } from "@/lib/date";
import { htmlToText } from "@/lib/html";
import { findEvent, findEventInIcs, type FoundEvent } from "@/lib/meeting-parse";
import { hasInvite } from "@/components/email-banners";
import { main } from "@/wailsjs/go/models";

/** Cards closed or events added in this session, so switching back keeps them that way. */
const handled = new Map<string, "dismissed" | { accountId: string; eventId: string }>();
const HANDLED_MAX = 200;

function remember(key: string, state: "dismissed" | { accountId: string; eventId: string }) {
  handled.delete(key);
  handled.set(key, state);
  if (handled.size > HANDLED_MAX) handled.delete(handled.keys().next().value!);
}

/** "11.12." style dates without spaces, with the weekday and, for another year, the year. */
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

// Calendars and senders shorten or decorate titles a little ("Re:", a booking number…).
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

/** The event a message's text mentions (drafts excepted). */
function eventIn(email: EmailDetail, ownAddresses: Set<string>): FoundEvent | null {
  if (!email.bodyFetched || email.isDraft) return null;
  return findEvent({
    subject: email.subject ?? "",
    text: email.bodyText || htmlToText(email.bodyHtml ?? ""),
    sentAt: new Date(email.receivedAt),
    sender: senderOf(email, ownAddresses),
  });
}

/**
 * The reader's addresses: the user's own, plus the message's only recipient (an .eml file or an
 * alias the user's identities do not list), so a calendar file does not name the reader as a guest.
 */
function readerAddresses(email: EmailDetail, ownAddresses: Set<string>): Set<string> {
  const to = email.to ?? [];
  if (to.length !== 1 || (email.cc ?? []).length || !senderOf(email, ownAddresses)) return ownAddresses;
  const only = (to[0].email || "").toLowerCase();
  return only && !ownAddresses.has(only) ? new Set([...ownAddresses, only]) : ownAddresses;
}

function icsAttachment(email: EmailDetail) {
  return (email.attachments ?? []).find((a) => {
    const type = (a.type || "").toLowerCase();
    return type.startsWith("text/calendar") || type === "application/ics" || (a.name || "").toLowerCase().endsWith(".ics");
  });
}

/**
 * For a message with an .ics file: undefined while checking, null when the invite banner covers it,
 * otherwise the event from the file (or from the text when the file cannot be read).
 */
function useInviteEvent(accountId: string, email: EmailDetail, ownAddresses: Set<string>, fromText: FoundEvent | null) {
  const [found, setFound] = useState<FoundEvent | null | undefined>(undefined);
  const invite = email.bodyFetched && !email.isDraft && hasInvite(email);
  useEffect(() => {
    if (!invite) return;
    let cancelled = false;
    (async () => {
      const banner = await api.getInvite(accountId, email.id).catch(() => null);
      if (banner) return null;
      const file = icsAttachment(email);
      if (!file) return fromText;
      try {
        const res = await fetch(blobUrl(accountId, file));
        return (res.ok && findEventInIcs(await res.text(), senderOf(email, ownAddresses), readerAddresses(email, ownAddresses))) || fromText;
      } catch {
        return fromText;
      }
    })().then((e) => !cancelled && setFound(e));
    return () => {
      cancelled = true;
    };
  }, [invite, accountId, email, ownAddresses, fromText]);
  return invite ? found : fromText;
}

/** The card above the message body for an event found in it. Mount it with key={email.id}. */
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
  const fromText = useMemo(() => eventIn(email, ownAddresses), [email, ownAddresses]);
  const event = useInviteEvent(accountId, email, ownAddresses, fromText) ?? null;
  const accounts = useAccounts();
  const [calendars, setCalendars] = useState<Calendar[]>([]);
  const [target, setTarget] = useState("");
  const [clashes, setClashes] = useState<EventOccurrence[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [state, setState] = useState(() => handled.get(key));
  // Added from this card on an earlier visit: it is in the calendar now, nothing to offer.
  const [addedBefore] = useState(() => typeof handled.get(key) === "object");
  const [now] = useState(() => Date.now());
  // Like Outlook, an event that is already over is not offered.
  const past = !!event && event.end.getTime() < now;
  const offer = !!event && !past && !addedBefore;
  // The card waits for the calendar check, so it does not flash up for an event that is already there.
  const [checked, setChecked] = useState(false);

  // Calendars the event can go to: the message's own account first, then the personal one.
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

  // What else is in the calendar at that time (and whether this event is there already).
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
  // Already in the calendar (accepted invitation, added by hand or on another device): nothing to offer.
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
              <AlertTriangle className="size-3.5 shrink-0 text-amber-600" />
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
