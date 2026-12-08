/**
 * Finds an event (meeting, call, appointment) mentioned in a message, the way Outlook's
 * "Suggested Meetings" does: locally, with rules for Czech, English, German and Chinese, no AI.
 *
 * It looks for dates (9.12.2026, 9. prosince, December 9, 2026-12-09, 12月9日, ve středu, 下周三,
 * zítra, 明天 …) and times (15:00, 9.30, 3 pm, v 15 h, um 15 Uhr, 下午3点, 15:00–16:30 …) that stand close together, scores
 * each pair by meeting words around it and by words that mean the date is something else (an
 * invoice due date, a delivery), and keeps the best one. A time zone written after the time
 * ("15:00 (Europe/Prague)", "9 AM EST", "(UTC+01:00)") is honoured: the wall time is read in that
 * zone, never shifted by hand, so "15:00 (Europe/Prague)" stays 15:00 for a user in Prague.
 */

export interface FoundEvent {
  title: string;
  start: Date;
  /** Exclusive for all-day events (the day after the last day), as in the calendar form. */
  end: Date;
  allDay: boolean;
  /** IANA zone to store the event in; empty for the user's own zone. */
  timeZone: string;
  /** The start as the message wrote it ("15:00 America/New_York"), when its zone differs from the user's. */
  sourceTime: string;
  location: string;
  virtualLocation: string;
  people: string[];
}

export interface MessageInput {
  subject: string;
  text: string;
  /** When the message was sent; relative dates and missing years are read from it. */
  sentAt: Date;
  /** Display name of the sender, shown as the other person taking part. */
  sender?: string;
}

const DEFAULT_MINUTES = 60;
const L = String.raw`\p{L}`;

// ---- words ---------------------------------------------------------------------------------

const MONTH_NAMES: Record<string, number> = {};
function months(names: string, month: number) {
  for (const n of names.split(" ")) MONTH_NAMES[n] = month;
}
months("ledna leden january jan januar jänner jaenner", 1);
months("února únor february feb februar", 2);
months("března březen march mar märz maerz", 3);
months("dubna duben april apr", 4);
months("května květen may mai", 5);
months("června červen june jun juni", 6);
months("července červenec july jul juli", 7);
months("srpna srpen august aug", 8);
months("září september sept sep", 9);
months("října říjen october oct oktober okt", 10);
months("listopadu listopad november nov", 11);
months("prosince prosinec december dec dezember dez", 12);

const WEEKDAY_NAMES: Record<string, number> = {};
function weekday(names: string, day: number) {
  for (const n of names.split(" ")) WEEKDAY_NAMES[n] = day;
}
weekday("neděle neděli sunday sonntag", 0);
weekday("pondělí monday montag", 1);
weekday("úterý tuesday dienstag", 2);
weekday("středa středu wednesday mittwoch", 3);
weekday("čtvrtek thursday donnerstag", 4);
weekday("pátek pátku friday freitag", 5);
weekday("sobota sobotu saturday samstag", 6);

const RELATIVE_DAYS: Record<string, number> = {
  dnes: 0, dneska: 0, today: 0, heute: 0,
  zítra: 1, zitra: 1, tomorrow: 1, morgen: 1,
  pozítří: 2, übermorgen: 2,
};

const alt = (words: string[]) =>
  words
    .slice()
    .sort((a, b) => b.length - a.length)
    .map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
    .join("|");

const MONTH_RE = alt(Object.keys(MONTH_NAMES));
const WEEKDAY_RE = alt(Object.keys(WEEKDAY_NAMES));
const RELATIVE_RE = alt(Object.keys(RELATIVE_DAYS));

/** Words near a date that make it a meeting. */
const MEETING_WORDS = new RegExp(
  `(?<![${L}])(?:schůz|sejdem|sejít|sejdu|setkán|porad|jednán|hovor|telefonát|videohovor|webinář|konferenc|pozvánk|rezervac|termín|návštěv|prohlídk|oběd|večeř|snídan|kafe|kávu|školení|workshop|meeting|meet\\b|call|appointment|reservation|booking|invitation|invite|webinar|conference|interview|lunch|dinner|breakfast|coffee|visit|training|besprechung|treffen|termin|einladung|sitzung|teams|zoom|webex)|会议|开会|例会|见面|会面|面谈|面试|约见|拜访|电话|通话|视频|聚餐|午饭|晚饭|培训|讲座|研讨`,
  "iu",
);

/** Words just before a date that make it something other than an event. */
const NOT_EVENT_WORDS = new RegExp(
  `(?:splatn|splatnost|faktur|vystaven|zdaniteln|objednáv|objednan|doruč|odeslán|expedic|platnost|platí do|narozen|due|invoice|order|ship|deliver|dispatch|valid|expir|issued|born|payment|rechnung|fällig|bestell|liefer|versand|gültig|zahlung|截止|到期|付款|发票|账单|订单|发货|快递|有效期|生日)[^\\n]{0,30}$`,
  "iu",
);

// ---- dates -------------------------------------------------------------------------------

interface DateHit {
  index: number;
  length: number;
  /** Year, month (1–12), day; year 0 means the message did not say. */
  y: number;
  m: number;
  d: number;
}

/** Czech or German texts write 9/12 as the 9th of December; English ones as September 12th. */
function daysFirst(text: string): boolean {
  return /[ěščřžůťďňÄÖÜäöüß]/.test(text);
}

function validDate(y: number, m: number, d: number) {
  if (m < 1 || m > 12 || d < 1 || d > 31) return false;
  if (!y) return true;
  const dt = new Date(y, m - 1, d);
  return dt.getMonth() === m - 1 && dt.getDate() === d;
}

function fullYear(y: string | undefined): number {
  if (!y) return 0;
  const n = +y;
  return n < 100 ? 2000 + n : n;
}

function findDates(text: string, sent: Date): DateHit[] {
  const hits: DateHit[] = [];
  const add = (index: number, length: number, y: number, m: number, d: number) => {
    if (validDate(y, m, d)) hits.push({ index, length, y, m, d });
  };
  const dmy = daysFirst(text);
  let r: RegExpExecArray | null;

  // 2026-12-09
  const iso = /(?<!\d)(\d{4})-(\d{2})-(\d{2})(?!\d)/g;
  while ((r = iso.exec(text))) add(r.index, r[0].length, +r[1], +r[2], +r[3]);

  // 9.12.  9. 12. 2026  09.12.26
  const dotted = /(?<![\d.])(\d{1,2})\.\s?(\d{1,2})\.(?:\s?(\d{4}|\d{2})(?![\d:.]))?/g;
  while ((r = dotted.exec(text))) add(r.index, r[0].length, fullYear(r[3]), +r[2], +r[1]);

  // 12/9/2026
  const slashed = /(?<![\d/])(\d{1,2})\/(\d{1,2})\/(\d{4}|\d{2})(?![\d/])/g;
  while ((r = slashed.exec(text))) {
    const a = +r[1];
    const b = +r[2];
    const dayFirst = a > 12 || (b <= 12 && dmy);
    add(r.index, r[0].length, fullYear(r[3]), dayFirst ? b : a, dayFirst ? a : b);
  }

  // 9. prosince 2026, 9 December, 9th of December
  const dayMonth = new RegExp(
    `(?<![\\d.])(\\d{1,2})(?:\\.|st|nd|rd|th)?\\s*(?:of\\s+)?(${MONTH_RE})\\.?(?![${L}])(?:,?\\s*(\\d{4})(?!\\d))?`,
    "giu",
  );
  while ((r = dayMonth.exec(text))) add(r.index, r[0].length, fullYear(r[3]), MONTH_NAMES[r[2].toLowerCase()], +r[1]);

  // December 9, 2026 / Dec 9th
  const monthDay = new RegExp(
    `(?<![${L}])(${MONTH_RE})\\.?\\s+(\\d{1,2})(?:st|nd|rd|th)?(?![\\d.:])(?:,?\\s*(\\d{4})(?!\\d))?`,
    "giu",
  );
  while ((r = monthDay.exec(text))) add(r.index, r[0].length, fullYear(r[3]), MONTH_NAMES[r[1].toLowerCase()], +r[2]);

  // 2026年12月9日, 12月9号
  const chinese = /(?:(\d{4})\s*年\s*)?(\d{1,2})\s*月\s*(\d{1,2})\s*[日号]/g;
  while ((r = chinese.exec(text))) add(r.index, r[0].length, +(r[1] ?? 0), +r[2], +r[3]);

  // 今天, 明天, 后天 (Chinese has no spaces, so no word boundaries)
  const chineseRelative = /今天|明天|后天|今日|明日/g;
  while ((r = chineseRelative.exec(text))) {
    const day = addDays(sent, { 今天: 0, 今日: 0, 明天: 1, 明日: 1, 后天: 2 }[r[0]] ?? 0);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate() });
  }

  // (下)周三, 星期三, 礼拜天
  const chineseWeekday = /(下|这|本)?\s*(?:周|星期|礼拜)([一二三四五六日天])/g;
  while ((r = chineseWeekday.exec(text))) {
    const end = r.index + r[0].length;
    if (hits.some((h) => h.index >= end && h.index - end <= 4)) continue;
    const target = "日一二三四五六".indexOf(r[2] === "天" ? "日" : r[2]);
    let ahead = (target - sent.getDay() + 7) % 7 || 7;
    if (r[1] === "下" && ahead + ((sent.getDay() + 6) % 7) < 7) ahead += 7;
    const day = addDays(sent, ahead);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate() });
  }

  // zítra, tomorrow, morgen ("heute Morgen" is this morning)
  const relative = new RegExp(`(?<![${L}])(${RELATIVE_RE})(?![${L}])`, "giu");
  while ((r = relative.exec(text))) {
    const word = r[1].toLowerCase();
    if (word === "morgen" && /heute\s*$/i.test(text.slice(Math.max(0, r.index - 8), r.index))) continue;
    const day = addDays(sent, RELATIVE_DAYS[word]);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate() });
  }

  // (příští) středu, (next) Wednesday, (nächsten) Mittwoch — unless a date follows right after
  const weekdays = new RegExp(
    `(?<![${L}])(?:(příští|přístí|next|nächste[nrm]?|kommende[nrm]?)\\s+)?(${WEEKDAY_RE})(?![${L}])`,
    "giu",
  );
  while ((r = weekdays.exec(text))) {
    const end = r.index + r[0].length;
    if (hits.some((h) => h.index >= end && h.index - end <= 4)) continue; // "Wednesday, December 9"
    const target = WEEKDAY_NAMES[r[2].toLowerCase()];
    let ahead = (target - sent.getDay() + 7) % 7 || 7;
    if (r[1]) {
      // "next Wednesday" said on a Monday is the one in the next week, not the day after tomorrow.
      const sameWeek = ahead + ((sent.getDay() + 6) % 7) < 7;
      if (sameWeek) ahead += 7;
    }
    const day = addDays(sent, ahead);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate() });
  }

  // The same span found by two patterns: keep the longer one.
  hits.sort((a, b) => a.index - b.index || b.length - a.length);
  return hits.filter((h, i) => !hits.slice(0, i).some((o) => h.index < o.index + o.length && h.index >= o.index));
}

// ---- times -------------------------------------------------------------------------------

interface TimeHit {
  index: number;
  length: number;
  h: number;
  min: number;
  /** End of a range ("15:00–16:30"), if any. */
  end?: { h: number; min: number };
}

const AMPM = String.raw`(a\.?\s?m\.?|p\.?\s?m\.?)(?![${"\\p{L}"}])`;
const CLOCK = String.raw`(\d{1,2})(?:[:.](\d{2}))?\s*(?:${AMPM})?`;
const HOUR_WORD = String.raw`(?:h|hod(?:in[ay]?|\.)?|uhr|o'?clock)(?![\p{L}])`;

function to24(h: number, ampm: string | undefined): number {
  if (!ampm) return h;
  const pm = ampm.toLowerCase().startsWith("p");
  if (h === 12) return pm ? 12 : 0;
  return pm ? h + 12 : h;
}

function validTime(h: number, m: number) {
  return h >= 0 && h <= 23 && m >= 0 && m <= 59;
}

function findTimes(text: string): TimeHit[] {
  const hits: TimeHit[] = [];
  let r: RegExpExecArray | null;
  const money = /^\s*(?:kč|czk|eur|€|\$|usd|%|,-)/i;

  // A clock time needs minutes, am/pm or an hour word, so that plain numbers are not times.
  const range = new RegExp(
    String.raw`(?<![\d.:/])(?:(?:od|from|von|between|mezi)\s+)?${CLOCK}\s*(${HOUR_WORD})?\s*(?:-|–|—|až|do|to|till|until|bis|and|a)\s*${CLOCK}\s*(${HOUR_WORD})?(?![\d.:])`,
    "giu",
  );
  while ((r = range.exec(text))) {
    const [, h1s, m1s, ap1, hw1, h2s, m2s, ap2, hw2] = r;
    if (!(m1s || ap1 || hw1 || m2s || ap2 || hw2)) continue;
    if (money.test(text.slice(r.index + r[0].length))) continue;
    let h1 = to24(+h1s, ap1);
    const h2 = to24(+h2s, ap2);
    if (!ap1 && ap2 && ap2.toLowerCase().startsWith("p") && +h1s < 12 && +h1s + 12 <= h2) h1 = +h1s + 12;
    const m1 = +(m1s ?? 0);
    const m2 = +(m2s ?? 0);
    if (!validTime(h1, m1) || !validTime(h2, m2)) continue;
    // "9.12. - 10.12." are dates, and "1 - 2 h" is a length.
    if (/^\./.test(text.slice(r.index + r[0].length))) continue;
    hits.push({ index: r.index, length: r[0].length, h: h1, min: m1, end: { h: h2, min: m2 } });
  }

  const single = new RegExp(
    String.raw`(?<![\d.:/,])(?:(?:v|ve|od|at|um|ab|from|von|kolem|around|gegen)\s+)?(\d{1,2})(?:([:.])(\d{2}))?\s*(?:${AMPM})?\s*(${HOUR_WORD})?(?![\d:])`,
    "giu",
  );
  while ((r = single.exec(text))) {
    const [whole, hs, sep, ms, ap, hw] = r;
    const prep = /^(?:v|ve|od|at|um|ab|from|von|kolem|around|gegen)\s/i.test(whole);
    if (!(ms || ap || hw)) continue;
    if (sep === "." && !(ap || hw) && /^\./.test(text.slice(r.index + whole.length))) continue; // 9.12.
    if (sep === "." && !(ap || hw || prep) && /^\s*\d/.test(text.slice(r.index + whole.length))) continue; // 1.5 2
    if (money.test(text.slice(r.index + whole.length))) continue;
    // "2 h" without a preposition is more often a length than a time.
    if (hw && !ms && !ap && !prep) continue;
    const h = to24(+hs, ap);
    const min = +(ms ?? 0);
    if (!validTime(h, min)) continue;
    if (hits.some((o) => r!.index < o.index + o.length && r!.index + whole.length > o.index)) continue;
    hits.push({ index: r.index, length: whole.length, h, min });
  }

  // 下午3点, 3点半, 15点30分, 上午9:30, 下午3点到4点
  const CN = String.raw`(上午|早上|中午|下午|晚上)?\s*(\d{1,2})(?:[:：](\d{2})|\s*[点時时](?:\s*(半|\d{1,2})\s*分?)?)`;
  const chineseTime = new RegExp(`${CN}(?:\\s*(?:到|至|-|–|~)\\s*${CN})?`, "g");
  while ((r = chineseTime.exec(text))) {
    const [whole, p1, h1s, m1s, k1, p2, h2s, m2s, k2] = r;
    if (!/[点時时]|上午|下午|晚上|早上|中午/.test(whole)) continue; // plain 15:00 is handled above
    // Without 上午/下午, "3点" in a work message means the afternoon.
    const cnHour = (h: number, part?: string) =>
      (part === "下午" || part === "晚上") && h < 12 ? h + 12 : (part === "中午" || !part) && h >= 1 && h <= 6 ? h + 12 : h;
    const cnMin = (m?: string, k?: string) => (m !== undefined ? +m : k === "半" ? 30 : k ? +k : 0);
    const h = cnHour(+h1s, p1);
    const min = cnMin(m1s, k1);
    if (!validTime(h, min)) continue;
    const hit: TimeHit = { index: r.index, length: whole.length, h, min };
    if (h2s) {
      const h2 = cnHour(+h2s, p2 ?? (p1 === "下午" || p1 === "晚上" ? p1 : undefined));
      const m2 = cnMin(m2s, k2);
      if (validTime(h2, m2)) hit.end = { h: h2, min: m2 };
    }
    for (let i = hits.length - 1; i >= 0; i--)
      if (hits[i].index < hit.index + hit.length && hits[i].index + hits[i].length > hit.index) hits.splice(i, 1);
    hits.push(hit);
  }

  const noon = new RegExp(`(?<![${L}])(?:v\\s+poledne|ve\\s+dvanáct|at\\s+noon|noon|mittags|um\\s+mittag)(?![${L}])`, "giu");
  while ((r = noon.exec(text))) hits.push({ index: r.index, length: r[0].length, h: 12, min: 0 });

  return hits.sort((a, b) => a.index - b.index);
}

// ---- time zones --------------------------------------------------------------------------

const ZONE_ABBR: Record<string, string> = {
  CET: "Europe/Berlin", CEST: "Europe/Berlin", MEZ: "Europe/Berlin", MESZ: "Europe/Berlin", SEČ: "Europe/Prague", SELČ: "Europe/Prague",
  WET: "Europe/Lisbon", WEST: "Europe/Lisbon", BST: "Europe/London", EET: "Europe/Athens", EEST: "Europe/Athens", MSK: "Europe/Moscow",
  EST: "America/New_York", EDT: "America/New_York", ET: "America/New_York",
  CST: "America/Chicago", CDT: "America/Chicago", CT: "America/Chicago",
  MST: "America/Denver", MDT: "America/Denver",
  PST: "America/Los_Angeles", PDT: "America/Los_Angeles", PT: "America/Los_Angeles",
  JST: "Asia/Tokyo", KST: "Asia/Seoul", SGT: "Asia/Singapore", HKT: "Asia/Hong_Kong",
  AEST: "Australia/Sydney", AEDT: "Australia/Sydney", NZST: "Pacific/Auckland", NZDT: "Pacific/Auckland",
  UTC: "UTC", GMT: "UTC", Z: "UTC",
};

const ZONE_WORDS: [RegExp, string][] = [
  [/^(?:středoevropsk|central european|mitteleurop)/i, "Europe/Berlin"],
  [/^(?:pražsk|prague time|prager zeit)/i, "Europe/Prague"],
  [/^(?:北京时间|beijing time|china standard)/i, "Asia/Shanghai"],
  [/^(?:eastern time|eastern standard|eastern daylight)/i, "America/New_York"],
  [/^(?:central time|central standard|central daylight)/i, "America/Chicago"],
  [/^(?:mountain time|mountain standard)/i, "America/Denver"],
  [/^(?:pacific time|pacific standard|pacific daylight)/i, "America/Los_Angeles"],
  [/^(?:london time|uk time|british)/i, "Europe/London"],
];

type Zone = { iana: string; label: string } | { offset: number; label: string };

function isZone(name: string): boolean {
  try {
    new Intl.DateTimeFormat("en-US", { timeZone: name });
    return true;
  } catch {
    return false;
  }
}

/** A zone written right after the time: "(Europe/Prague)", "EST", "GMT+1", "(UTC+01:00) Prague". */
function zoneAfter(text: string): Zone | null {
  const s = text.slice(0, 40).replace(/^[\s,(，（]*/, "");
  let r = /^([A-Z][A-Za-z]+\/[A-Z][A-Za-z_]+(?:\/[A-Za-z_]+)?)/.exec(s);
  if (r && isZone(r[1])) return { iana: r[1], label: r[1] };
  r = /^(?:UTC|GMT)\s?([+-−])\s?(\d{1,2})(?::?(\d{2}))?/.exec(s);
  if (r) {
    const off = (+r[2] * 60 + +(r[3] ?? 0)) * (r[1] === "+" ? 1 : -1);
    if (Math.abs(off) <= 14 * 60) return { offset: off, label: `UTC${r[1] === "+" ? "+" : "-"}${r[2]}${r[3] ? `:${r[3]}` : ""}` };
  }
  r = /^([A-ZČ]{1,5})(?![\p{L}])/u.exec(s);
  if (r && ZONE_ABBR[r[1]]) return { iana: ZONE_ABBR[r[1]], label: r[1] };
  for (const [re, iana] of ZONE_WORDS) if (re.test(s)) return { iana, label: iana };
  return null;
}

/** Minutes the zone is ahead of UTC at that moment. */
function zoneOffset(zone: string, at: number): number {
  const parts = new Intl.DateTimeFormat("en-US", {
    timeZone: zone,
    hourCycle: "h23",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  }).formatToParts(new Date(at));
  const get = (t: string) => +(parts.find((p) => p.type === t)?.value ?? 0);
  const asUTC = Date.UTC(get("year"), get("month") - 1, get("day"), get("hour") % 24, get("minute"));
  return Math.round((asUTC - Math.floor(at / 60000) * 60000) / 60000);
}

/** The moment a wall time in a zone is. */
export function wallTimeIn(zone: Zone | null, y: number, m: number, d: number, h: number, min: number): Date {
  if (!zone) return new Date(y, m - 1, d, h, min);
  const guess = Date.UTC(y, m - 1, d, h, min);
  if ("offset" in zone) return new Date(guess - zone.offset * 60000);
  let off = zoneOffset(zone.iana, guess);
  let t = guess - off * 60000;
  const again = zoneOffset(zone.iana, t);
  if (again !== off) {
    off = again;
    t = guess - off * 60000;
  }
  return new Date(t);
}

// ---- lengths, places, people -------------------------------------------------------------

const DURATION = new RegExp(
  String.raw`(?<![\d.,:])(\d{1,3}(?:[.,]\d)?)\s*-?\s*((?:min(?:ut[ay]?|utes?|uten|\.)?|hodin[ay]?|hodinu|hod\.|hours?|hrs?|stunden?|std\.)(?![\p{L}])|分钟|个?小时)`,
  "giu",
);
const HALF_HOUR_WORDS = /(?<![\p{L}])(?:půl\s*hodiny|půlhodin|half an hour|halbe stunde)(?![\p{L}])|半小时|半个小时/iu;

function durationMinutes(text: string): number {
  let r: RegExpExecArray | null;
  DURATION.lastIndex = 0;
  while ((r = DURATION.exec(text))) {
    const n = parseFloat(r[1].replace(",", "."));
    const unit = r[2].toLowerCase();
    const mins = unit.startsWith("min") || unit === "分钟" ? n : n * 60;
    if (mins >= 5 && mins <= 12 * 60) return Math.round(mins);
  }
  if (HALF_HOUR_WORDS.test(text)) return 30;
  return 0;
}

const LOCATION_LINE =
  /(?:^|[.!?;]\s+|[。！？；]\s*)[ \t*•-]*(?:location|where|venue|address|room|místo(?:\s+konání)?|kde|adresa|místnost|sraz|ort|raum|adresse|treffpunkt|地点|地址|会议室)\s*[:：]\s*(.{2,150}?)\s*$/imu;

const MEETING_LINK =
  /https?:\/\/[^\s<>"')\]]*(?:teams\.microsoft\.com\/l\/meetup-join|teams\.live\.com\/meet|zoom\.us\/(?:j|my|w)\/|meet\.google\.com\/|webex\.com\/|whereby\.com\/|meet\.jit\.si\/|gotomeeting\.com\/join)[^\s<>"')\]]*/i;

const PEOPLE_LINE =
  /(?:^|[.!?;]\s+|[。！？；]\s*)[ \t*•-]*(?:attendees|participants|who|účastníci|kdo|teilnehmer|wer|参会人员?|参与者|与会者|参加人员?)\s*[:：]\s*(.{2,200}?)\s*$/imu;

// ---- putting it together -----------------------------------------------------------------

/** Cut quoted history so an old date further down a reply is not offered. */
function ownText(text: string): string {
  const cut = text.search(
    /^(?:>|-{2,}\s*(?:original message|původní zpráva|ursprüngliche nachricht|原始邮件)|_{5,}\s*$|(?:from|od|von|发件人)[:：]\s*.+\n(?:sent|odesláno|datum|gesendet|date|发送时间|日期)[:：]|on .{6,80} wrote:|dne .{6,80} napsal|am .{6,80} schrieb)/im,
  );
  return cut > 0 ? text.slice(0, cut) : text;
}

function addDays(d: Date, n: number): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + n);
}

/** Subject without Re:/Fwd:/Reminder: and without the date and time it ends with. */
function titleFrom(subject: string, cutAt: number): string {
  let s = subject.replace(
    /^\s*(?:(?:re|fw|fwd|aw|wg|odp|vs|tr|reminder|připomínka|připomenutí|erinnerung|pozvánka|invitation|einladung|updated invitation|aktualizovaná pozvánka|回复|答复|转发|提醒|邀请)\s*[:：]\s*)+/i,
    "",
  );
  const prefix = subject.length - s.length;
  if (cutAt > prefix) {
    const head = s
      .slice(0, cutAt - prefix)
      .replace(/[\s,;:(–-]*(?:at|on|in|am|um|v|ve|dne|od|in der|ab)?[\s,;:(–-]*$/i, "")
      .trim();
    if (head.length >= 4) s = head;
  }
  return s.trim();
}

/** The best event in a message, or null. */
export function findEvent({ subject, text, sentAt, sender }: MessageInput): FoundEvent | null {
  const head = (subject || "").replace(/\s+/g, " ").trim();
  const body = ownText(text || "")
    .replace(/[   ]/g, " ")
    .slice(0, 15000);
  const all = `${head}\n\n${body}`;
  const subjectEnd = head.length;

  const dates = findDates(all, sentAt);
  if (dates.length === 0) return null;
  const times = findTimes(all);
  const sentDay = new Date(sentAt.getFullYear(), sentAt.getMonth(), sentAt.getDate());
  const distinctDays = new Set(dates.map((d) => `${d.y}-${d.m}-${d.d}`)).size;

  let best: { score: number; date: DateHit; time?: TimeHit } | null = null;
  for (const date of dates) {
    const dateEnd = date.index + date.length;
    // The nearest time on the same line, after the date (up to 60 characters) or before it (40).
    let time: TimeHit | undefined;
    let gap = Infinity;
    for (const t of times) {
      const between =
        t.index >= dateEnd ? all.slice(dateEnd, t.index) : t.index + t.length <= date.index ? all.slice(t.index + t.length, date.index) : null;
      // Same paragraph and sentence: "15.12. sleva 30 %. Otevírací doba 9–17 h" is two things.
      if (between === null || between.includes("\n\n") || /[.!?;](?:\s|$)|[。！？；]/.test(between)) continue;
      const g = between.length;
      const limit = t.index >= dateEnd ? 60 : 40;
      if (g <= limit && g < gap) {
        gap = g;
        time = t;
      }
    }
    const around = all.slice(Math.max(0, date.index - 150), dateEnd + 150);
    let score = 0;
    if (time) score += 3;
    if (MEETING_WORDS.test(around)) score += 2;
    if (date.index < subjectEnd) score += 2;
    if (NOT_EVENT_WORDS.test(all.slice(Math.max(0, date.index - 40), date.index))) score -= 5;
    // A date before the message was sent is history, not a plan.
    // Without a year, a day up to two months back is history too ("na schůzce 1.12."), later ones are next year.
    const when = new Date(date.y || sentAt.getFullYear(), date.m - 1, date.d);
    if (when < addDays(sentDay, -1) && (date.y || when >= addDays(sentDay, -60))) score -= 4;
    if (score < 3 || (!time && score < 4)) continue;
    if (!best || score > best.score) best = { score, date, time };
  }
  if (!best) return null;
  // A newsletter full of dates: only take one the subject itself names.
  if (distinctDays > 6 && best.date.index > subjectEnd) return null;

  const { date, time } = best;
  let y = date.y;
  if (!y) {
    y = sentAt.getFullYear();
    if (new Date(y, date.m - 1, date.d) < addDays(sentDay, -1)) y += 1;
  }

  const location = LOCATION_LINE.exec(body)?.[1]?.trim() ?? "";
  const link = MEETING_LINK.exec(body)?.[0]?.replace(/[.,;]+$/, "") ?? "";
  const people: string[] = [];
  const listed = PEOPLE_LINE.exec(body)?.[1];
  if (listed) for (const p of listed.split(/[,;，、；]/)) if (p.trim()) people.push(p.trim());
  if (sender && !people.some((p) => p.toLowerCase().includes(sender.toLowerCase()))) people.unshift(sender);

  const firstInSubject = Math.min(
    ...[date, time].filter((h): h is DateHit | TimeHit => !!h && h.index < subjectEnd).map((h) => h.index),
    subjectEnd,
  );
  const title = titleFrom(head, firstInSubject) || head;

  if (!time) {
    const start = new Date(y, date.m - 1, date.d);
    return { title, start, end: addDays(start, 1), allDay: true, timeZone: "", sourceTime: "", location, virtualLocation: link, people };
  }

  const zone = zoneAfter(all.slice(time.index + time.length));
  const start = wallTimeIn(zone, y, date.m, date.d, time.h, time.min);
  let end: Date;
  if (time.end) {
    end = wallTimeIn(zone, y, date.m, date.d, time.end.h, time.end.min);
    if (end <= start) end = new Date(end.getTime() + 86400000); // 22:00–01:00
  } else {
    const mins = durationMinutes(all) || DEFAULT_MINUTES;
    end = new Date(start.getTime() + mins * 60000);
  }

  return { title, start, end, allDay: false, ...zoneNote(zone, start, time.h, time.min), location, virtualLocation: link, people };
}

/** Store in the message's zone only when it really differs from the user's at that moment. */
function zoneNote(zone: Zone | null, start: Date, h: number, min: number): { timeZone: string; sourceTime: string } {
  if (!zone) return { timeZone: "", sourceTime: "" };
  const zoneOff = "offset" in zone ? zone.offset : zoneOffset(zone.iana, start.getTime());
  if (zoneOff === -start.getTimezoneOffset()) return { timeZone: "", sourceTime: "" };
  return {
    timeZone: "iana" in zone ? zone.iana : "",
    sourceTime: `${String(h).padStart(2, "0")}:${String(min).padStart(2, "0")} ${zone.label}`,
  };
}

// ---- calendar files ----------------------------------------------------------------------

/** Windows zone names Outlook and Exchange write in TZID. */
const WINDOWS_ZONES: Record<string, string> = {
  "central europe standard time": "Europe/Prague",
  "central european standard time": "Europe/Warsaw",
  "w. europe standard time": "Europe/Berlin",
  "romance standard time": "Europe/Paris",
  "gmt standard time": "Europe/London",
  "greenwich standard time": "UTC",
  "e. europe standard time": "Europe/Bucharest",
  "fle standard time": "Europe/Kiev",
  "russian standard time": "Europe/Moscow",
  "eastern standard time": "America/New_York",
  "central standard time": "America/Chicago",
  "mountain standard time": "America/Denver",
  "pacific standard time": "America/Los_Angeles",
  "china standard time": "Asia/Shanghai",
  "tokyo standard time": "Asia/Tokyo",
  "utc": "UTC",
};

function icsZone(tzid: string | undefined): Zone | null {
  if (!tzid) return null;
  const name = tzid.replace(/^"|"$/g, "").replace(/^\/+/, "").trim();
  if (isZone(name)) return { iana: name, label: name };
  const win = WINDOWS_ZONES[name.toLowerCase()];
  if (win) return { iana: win, label: win };
  return zoneAfter(name); // "(UTC+01:00) Amsterdam, Berlin…"
}

function icsText(v: string): string {
  return v.replace(/\\([\\;,nN])/g, (_, c: string) => (c === "n" || c === "N" ? "\n" : c)).trim();
}

function icsDuration(v: string): number {
  const r = /^([+-])?P(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?$/.exec(v.trim());
  if (!r) return 0;
  const [, sign, w, d, h, m, sec] = r;
  const ms = (((+(w ?? 0) * 7 + +(d ?? 0)) * 24 + +(h ?? 0)) * 60 + +(m ?? 0)) * 60000 + +(sec ?? 0) * 1000;
  return sign === "-" ? -ms : ms;
}

/** The first event in an .ics file, for a message whose invitation the server cannot read. */
export function findEventInIcs(ics: string, sender?: string, own?: Set<string>): FoundEvent | null {
  const text = ics.replace(/\r?\n[ \t]/g, "");
  if (/^METHOD:CANCEL/im.test(text)) return null;
  const block = /BEGIN:VEVENT\r?\n([\s\S]*?)END:VEVENT/i.exec(text)?.[1];
  if (!block) return null;
  const props = new Map<string, { params: Record<string, string>; value: string }[]>();
  for (const line of block.split(/\r?\n/)) {
    const r = /^([A-Za-z0-9-]+)((?:;[^:;]+=(?:"[^"]*"|[^:;]*))*):(.*)$/.exec(line);
    if (!r) continue;
    const params: Record<string, string> = {};
    for (const p of r[2].matchAll(/;([^=;]+)=("[^"]*"|[^:;]*)/g)) params[p[1].toUpperCase()] = p[2].replace(/^"|"$/g, "");
    const name = r[1].toUpperCase();
    props.set(name, [...(props.get(name) ?? []), { params, value: r[3] }]);
  }
  const one = (name: string) => props.get(name)?.[0];
  if (/^cancelled$/i.test(one("STATUS")?.value ?? "")) return null;

  const when = (p: { params: Record<string, string>; value: string } | undefined) => {
    const r = p && /^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2})(\d{2})?(Z)?)?$/.exec(p.value.trim());
    if (!r) return null;
    const [, y, mo, d, h, mi, , utc] = r;
    if (h === undefined) return { date: new Date(+y, +mo - 1, +d), allDay: true, zone: null, h: 0, min: 0 };
    const zone: Zone | null = utc ? { iana: "UTC", label: "UTC" } : icsZone(p.params.TZID);
    return { date: wallTimeIn(zone, +y, +mo, +d, +h, +mi), allDay: false, zone, h: +h, min: +mi };
  };
  const start = when(one("DTSTART"));
  if (!start) return null;
  let end = when(one("DTEND"))?.date ?? null;
  if (!end) {
    const dur = icsDuration(one("DURATION")?.value ?? "");
    end = new Date(start.date.getTime() + (dur > 0 ? dur : start.allDay ? 86400000 : DEFAULT_MINUTES * 60000));
  }
  if (end <= start.date) end = new Date(start.date.getTime() + (start.allDay ? 86400000 : DEFAULT_MINUTES * 60000));

  const description = icsText(one("DESCRIPTION")?.value ?? "");
  const link =
    [one("X-MICROSOFT-SKYPETEAMSMEETINGURL")?.value, one("URL")?.value, MEETING_LINK.exec(description)?.[0]]
      .map((v) => (v ?? "").trim())
      .find((v) => MEETING_LINK.test(v)) ?? "";
  const people: string[] = [];
  for (const p of [...(props.get("ORGANIZER") ?? []), ...(props.get("ATTENDEE") ?? [])]) {
    const address = p.value.replace(/^mailto:/i, "").trim().toLowerCase();
    if (own?.has(address)) continue; // the reader themselves
    const name = p.params.CN || address;
    if (name && !people.includes(name)) people.push(name);
  }
  if (sender && people.length === 0) people.push(sender);

  // A UTC time in the file is just how it was written down: show it in the user's zone, no note.
  const zone = start.zone && "iana" in start.zone && start.zone.iana === "UTC" ? null : start.zone;
  return {
    title: icsText(one("SUMMARY")?.value ?? ""),
    start: start.date,
    end,
    allDay: start.allDay,
    ...(start.allDay ? { timeZone: "", sourceTime: "" } : zoneNote(zone, start.date, start.h, start.min)),
    location: icsText(one("LOCATION")?.value ?? ""),
    virtualLocation: link,
    people: people.slice(0, 8),
  };
}
