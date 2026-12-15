/**
 * 找出邮件里提到的日程（会议、通话、预约），类似 Outlook 的「建议的会议」：本机按规则识别捷克语、英语、德语、中文，不用 AI。
 *
 * 找日期（9.12.2026、9. prosince、December 9、2026-12-09、12月9日、ve středu、下周三、zítra、明天 …）
 * 与时间（15:00、9.30、3 pm、v 15 h、um 15 Uhr、下午3点、15:00–16:30 …）挨在一起的组合，
 * 按周围的会议用词加分、按表示别的意思的词（发票到期、送货）减分，取最高的一个。
 * 时间后面写了时区（「15:00 (Europe/Prague)」「9 AM EST」「(UTC+01:00)」）时按该时区读墙上时间，
 * 不手工平移：「15:00 (Europe/Prague)」对布拉格的用户仍是 15:00。
 */

export interface FoundEvent {
  title: string;
  start: Date;
  /** 全天日程为开区间（最后一天的次日），与日历表单一致。 */
  end: Date;
  allDay: boolean;
  /** 日程存进哪个 IANA 时区；空为用户本机时区。 */
  timeZone: string;
  /** 时区与用户不同时，邮件原文写的开始时间（「15:00 America/New_York」）。 */
  sourceTime: string;
  location: string;
  virtualLocation: string;
  people: string[];
}

export interface MessageInput {
  subject: string;
  text: string;
  /** 邮件发出时间；相对日期与省略的年份据此推算。 */
  sentAt: Date;
  /** 发件人显示名，作为另一位参与者显示。 */
  sender?: string;
}

const DEFAULT_MINUTES = 60;
const L = String.raw`\p{L}`;

// ---- 词表 --------------------------------------------------------------------------------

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

/** 出现在日期附近、说明这是会议的词。 */
const MEETING_WORDS = new RegExp(
  `(?<![${L}])(?:schůz|sejdem|sejít|sejdu|setkán|porad|jednán|hovor|telefonát|videohovor|webinář|konferenc|pozvánk|rezervac|termín|návštěv|prohlídk|oběd|večeř|snídan|kafe|kávu|školení|workshop|meeting|meet\\b|call|appointment|reservation|booking|invitation|invite|webinar|conference|interview|lunch|dinner|breakfast|coffee|visit|training|besprechung|treffen|termin(?!al|at)|einladung|sitzung|teams|zoom|webex)|会议|开会|例会|见面|会面|面谈|面试|约见|拜访|电话|通话|视频|聚餐|午饭|晚饭|培训|讲座|研讨`,
  "iu",
);

/** 紧挨在日期前、说明它不是日程的词。 */
const NOT_EVENT_WORDS = new RegExp(
  `(?:splatn|splatnost|faktur|vystaven|zdaniteln|objednáv|objednan|doruč|odeslán|expedic|platnost|platí do|narozen|due|invoice|order|ship|deliver|dispatch|valid|expir|issued|born|payment|rechnung|fällig|bestell|liefer|versand|gültig|zahlung|截止|到期|付款|发票|账单|订单|发货|快递|有效期|生日)[^\\n]{0,30}$`,
  "iu",
);

// ---- 日期 --------------------------------------------------------------------------------

interface DateHit {
  index: number;
  length: number;
  /** 年、月（1–12）、日；年为 0 表示邮件没写。 */
  y: number;
  m: number;
  d: number;
  /** 由星期几、「明天」这类词按发信日推出来的日期。 */
  inferred?: boolean;
}

/** 捷克语、德语里 9/12 是 12 月 9 日，英语里是 9 月 12 日。 */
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

  // 2026/12/14（中文、日文的写法）
  const ymd = /(?<![\d/])(\d{4})\/(\d{1,2})\/(\d{1,2})(?![\d/])/g;
  while ((r = ymd.exec(text))) add(r.index, r[0].length, +r[1], +r[2], +r[3]);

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
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate(), inferred: true });
  }

  // 紧跟在日期后的星期几只是注明（「2026/12/14周一」「12月9日（周三）」「December 9 (Wednesday)」），不另算一天。
  const explicit = hits.filter((h) => !h.inferred);
  const annotates = (index: number) =>
    explicit.some((h) => h.index + h.length <= index && /^[\s,，(（]{0,3}$/.test(text.slice(h.index + h.length, index)));

  // (下)周三, 星期三, 礼拜天
  const chineseWeekday = /(下|这|本)?\s*(?:周|星期|礼拜)([一二三四五六日天])/g;
  while ((r = chineseWeekday.exec(text))) {
    const end = r.index + r[0].length;
    if (hits.some((h) => h.index >= end && h.index - end <= 4) || annotates(r.index)) continue;
    const target = "日一二三四五六".indexOf(r[2] === "天" ? "日" : r[2]);
    let ahead = (target - sent.getDay() + 7) % 7 || 7;
    if (r[1] === "下" && ahead + ((sent.getDay() + 6) % 7) < 7) ahead += 7;
    const day = addDays(sent, ahead);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate(), inferred: true });
  }

  // zítra、tomorrow、morgen（「heute Morgen」是今天早上）
  const relative = new RegExp(`(?<![${L}])(${RELATIVE_RE})(?![${L}])`, "giu");
  while ((r = relative.exec(text))) {
    const word = r[1].toLowerCase();
    if (word === "morgen" && /heute\s*$/i.test(text.slice(Math.max(0, r.index - 8), r.index))) continue;
    const day = addDays(sent, RELATIVE_DAYS[word]);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate(), inferred: true });
  }

  // (příští) středu、(next) Wednesday、(nächsten) Mittwoch，后面紧跟日期时不算
  const weekdays = new RegExp(
    `(?<![${L}])(?:(příští|přístí|next|nächste[nrm]?|kommende[nrm]?)\\s+)?(${WEEKDAY_RE})(?![${L}])`,
    "giu",
  );
  while ((r = weekdays.exec(text))) {
    const end = r.index + r[0].length;
    if (hits.some((h) => h.index >= end && h.index - end <= 4) || annotates(r.index)) continue; // "Wednesday, December 9"
    const target = WEEKDAY_NAMES[r[2].toLowerCase()];
    let ahead = (target - sent.getDay() + 7) % 7 || 7;
    if (r[1]) {
      // 周一说的「next Wednesday」是下周三，不是后天。
      const sameWeek = ahead + ((sent.getDay() + 6) % 7) < 7;
      if (sameWeek) ahead += 7;
    }
    const day = addDays(sent, ahead);
    hits.push({ index: r.index, length: r[0].length, y: day.getFullYear(), m: day.getMonth() + 1, d: day.getDate(), inferred: true });
  }

  // 两个写法命中同一段时保留较长的。
  hits.sort((a, b) => a.index - b.index || b.length - a.length);
  return hits.filter((h, i) => !hits.slice(0, i).some((o) => h.index < o.index + o.length && h.index >= o.index));
}

// ---- 时间 --------------------------------------------------------------------------------

interface TimeHit {
  index: number;
  length: number;
  h: number;
  min: number;
  /** 区间（「15:00–16:30」）的结束时间。 */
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
  // 9.30 写法只在捷克语、德语里常见; 其它语言里 2.10、3.5 多是版本号与数量。
  const dotTimes = daysFirst(text);
  let r: RegExpExecArray | null;
  const money = /^\s*(?:kč|czk|eur|€|\$|usd|%|,-)/i;

  // 钟点要带分钟、am/pm 或「点钟」类的词，光秃秃的数字不算时间。
  const range = new RegExp(
    String.raw`(?<![\d.:/])(?:(?:od|from|von|between|mezi)\s+)?${CLOCK}\s*(${HOUR_WORD})?\s*(?:-|–|—|až|do|to|till|until|bis|and|a)\s*${CLOCK}\s*(${HOUR_WORD})?(?![\d.:])`,
    "giu",
  );
  while ((r = range.exec(text))) {
    const [, h1s, m1s, ap1, hw1, h2s, m2s, ap2, hw2] = r;
    if (!(m1s || ap1 || hw1 || m2s || ap2 || hw2)) continue;
    const ranged = /^(?:od|from|von|between|mezi)\s/i.test(r[0]);
    if (!dotTimes && !(ap1 || hw1 || ap2 || hw2 || ranged) && /^\D*\d{1,2}\.\d{2}/.test(r[0])) continue;
    if (money.test(text.slice(r.index + r[0].length))) continue;
    let h1 = to24(+h1s, ap1);
    const h2 = to24(+h2s, ap2);
    if (!ap1 && ap2 && ap2.toLowerCase().startsWith("p") && +h1s < 12 && +h1s + 12 <= h2) h1 = +h1s + 12;
    const m1 = +(m1s ?? 0);
    const m2 = +(m2s ?? 0);
    if (!validTime(h1, m1) || !validTime(h2, m2)) continue;
    // 「9.12. - 10.12.」是日期，「1 - 2 h」是时长。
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
    if (sep === "." && !(ap || hw || prep) && !dotTimes) continue; // 版本 2.10
    if (sep === "." && !(ap || hw) && /^\./.test(text.slice(r.index + whole.length))) continue; // 9.12.
    if (sep === "." && !(ap || hw || prep) && /^\s*\d/.test(text.slice(r.index + whole.length))) continue; // 1.5 2
    if (money.test(text.slice(r.index + whole.length))) continue;
    // 没有介词的「2 h」多半是时长而不是时间。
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
    if (!/[点時时]|上午|下午|晚上|早上|中午/.test(whole)) continue; // 不带「点」的 15:00 上面已处理
    // 光秃秃的「3点」也可能是条数（以下3点意见、2点材料）: 没写时段、分钟与区间时,
    // 要求紧跟在日期、介词之后, 或后面是「钟 / 整 / 开 / 见」。
    if (!p1 && m1s === undefined && !k1 && !h2s) {
      const before = text.slice(Math.max(0, r.index - 4), r.index).replace(/\s+$/, "");
      const after = text.slice(r.index + whole.length, r.index + whole.length + 2);
      const dated = /(?:[日号天在于约从到是]|(?:周|星期|礼拜)[一二三四五六日天])$/.test(before);
      if (!dated && !/^(?:钟|整|开|见)/.test(after)) continue;
    }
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

// ---- 时区 --------------------------------------------------------------------------------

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

/** 紧跟在时间后的时区：「(Europe/Prague)」「EST」「GMT+1」「(UTC+01:00) Prague」。 */
function zoneAfter(text: string, han = false): Zone | null {
  const s = text.slice(0, 40).replace(/^[\s,(，（]*/, "");
  let r = /^([A-Z][A-Za-z]+\/[A-Z][A-Za-z_]+(?:\/[A-Za-z_]+)?)/.exec(s);
  if (r && isZone(r[1])) return { iana: r[1], label: r[1] };
  r = /^(?:UTC|GMT)\s?([+-−])\s?(\d{1,2})(?::?(\d{2}))?/.exec(s);
  if (r) {
    const off = (+r[2] * 60 + +(r[3] ?? 0)) * (r[1] === "+" ? 1 : -1);
    if (Math.abs(off) <= 14 * 60) return { offset: off, label: `UTC${r[1] === "+" ? "+" : "-"}${r[2]}${r[3] ? `:${r[3]}` : ""}` };
  }
  r = /^([A-ZČ]{1,5})(?![\p{L}])/u.exec(s);
  // 中文邮件里的 CST 指中国标准时间, 不是美国中部时间。
  if (r && r[1] === "CST" && han) return { iana: "Asia/Shanghai", label: r[1] };
  if (r && ZONE_ABBR[r[1]]) return { iana: ZONE_ABBR[r[1]], label: r[1] };
  for (const [re, iana] of ZONE_WORDS) if (re.test(s)) return { iana, label: iana };
  return null;
}

/** 该时刻此时区比 UTC 快多少分钟。 */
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

/** 某时区的墙上时间对应的时刻。 */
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

// ---- 时长、地点、参与者 -------------------------------------------------------------------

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

// ---- 组合 --------------------------------------------------------------------------------

/**
 * 引用开始的地方：`>` 引用行、原始邮件 / 转发分隔线、Outlook 式的「From: / Sent:」头块、
 * 各语言的归属行（「On … wrote:」「在 … 写道：」「Dne … napsal(a):」…）。
 * 归属行按行尾认，被折成两行时（Gmail 纯文本）从「On / Am / 在 …」那一行算起。
 */
const QUOTE_START = new RegExp(
  [
    String.raw`^[ \t]*>`,
    String.raw`^[ \t]*[-_=* \t]{2,}(?:original message|forwarded message|původní zpráva|přeposlaná zpráva|ursprüngliche nachricht|weitergeleitete nachricht|исходное сообщение|пересылаемое сообщение|пересланное сообщение|原始邮件|转发邮件|转发的邮件)[-_=* \t]*$`,
    String.raw`^[ \t]*(?:begin forwarded message|anfang der weitergeleiteten nachricht|začátek přeposlané zprávy)[ \t]*:`,
    String.raw`^[ \t]*_{5,}[ \t]*$`,
    // 第二行起只认 Sent / Date / Subject 这类头：「From: 9:00 / To: 10:00」可能是正文里的时间。
    String.raw`^[ \t]*\*?(?:from|od|von|от|发件人|寄件者)\*?[ \t]*[:：][^\n]*\n(?:[^\n]*\n){0,2}[ \t]*\*?(?:sent|date|subject|odesláno|datum|předmět|gesendet|betreff|отправлено|дата|тема|发送时间|日期|主题)\*?[ \t]*[:：]`,
    String.raw`^(?:[ \t]*(?:(?:on|am|dne|le|el|il|в)[ \t]|在)[^\n]*\n)?[^\n]*(?:wrote|schrieb[^\n]{0,150}?|napsal(?:\(a\)|a)?|пишет|написал(?:\(а\)|а)?|a écrit|escribió|ha scritto|写道)[ \t]*[:：][ \t]*$`,
  ].join("|"),
  "imu",
);

/**
 * 截掉引用的往来：回复下面的旧日期不是新安排（引用里「在 2026/12/14周一 18:35 … 写道」曾被当成下周一的日程）。
 * 整封都是引用（只转发、没写字）时不留任何正文。
 */
function ownText(text: string): string {
  const cut = text.search(QUOTE_START);
  return cut >= 0 ? text.slice(0, cut) : text;
}

/** 引用容器：本应用的 div.czl-quote、Gmail、Thunderbird、Yahoo 与所有 blockquote（含 Apple Mail 的 type=cite）。 */
const QUOTE_ELEMENT =
  /<(blockquote)\b[^>]*>|<(div)\b[^>]*\bclass\s*=\s*["']?[^"'>]*\b(?:czl-quote|gmail_quote|moz-cite-prefix|yahoo_quoted)\b[^>]*>/gi;
/** Outlook 的回复 / 转发头：它之后全是原邮件。 */
const QUOTE_TAIL = /<[a-z]+\b[^>]*\bid\s*=\s*["']?(?:appendonsend|divRplyFwdMsg)\b[^>]*>/i;

/**
 * 去掉 HTML 正文里的引用：引用容器整个删掉（穿插回复时引用之间的新内容保留），
 * Outlook 的回复头之后整段截掉。按标签名计层数找配对的结束标签，不需要 DOM。
 */
export function withoutQuotedHtml(html: string): string {
  let s = html;
  const tail = s.search(QUOTE_TAIL);
  if (tail >= 0) s = s.slice(0, tail);
  let out = "";
  let from = 0;
  QUOTE_ELEMENT.lastIndex = 0;
  let r: RegExpExecArray | null;
  while ((r = QUOTE_ELEMENT.exec(s))) {
    const tag = (r[1] || r[2]).toLowerCase();
    const tags = new RegExp(`<(/?)${tag}\\b[^>]*>`, "gi");
    tags.lastIndex = r.index + r[0].length;
    let depth = 1;
    let end = s.length;
    let t: RegExpExecArray | null;
    while ((t = tags.exec(s))) {
      depth += t[1] ? -1 : 1;
      if (depth === 0) {
        end = t.index + t[0].length;
        break;
      }
    }
    out += s.slice(from, r.index);
    from = end;
    QUOTE_ELEMENT.lastIndex = end;
  }
  return out + s.slice(from);
}

function addDays(d: Date, n: number): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + n);
}

/** 去掉 Re:/Fwd:/Reminder: 前缀与结尾日期时间的主题。 */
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

/** 邮件里最像日程的一个，没有为 null。 */
export function findEvent({ subject, text, sentAt, sender }: MessageInput): FoundEvent | null {
  const head = (subject || "").replace(/\s+/g, " ").trim();
  const body = ownText((text || "").replace(/\r\n?/g, "\n"))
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
    // 同一行里最近的时间：日期后 60 字以内或日期前 40 字以内。
    let time: TimeHit | undefined;
    let gap = Infinity;
    for (const t of times) {
      const between =
        t.index >= dateEnd ? all.slice(dateEnd, t.index) : t.index + t.length <= date.index ? all.slice(t.index + t.length, date.index) : null;
      // 须在同段同句：「15.12. sleva 30 %. Otevírací doba 9–17 h」是两件事。
      if (between === null || between.includes("\n\n") || /[.!?;](?:\s|$)|[。！？；]/.test(between)) continue;
      const g = between.length;
      const limit = t.index >= dateEnd ? 60 : 40;
      if (g <= limit && g < gap) {
        gap = g;
        time = t;
      }
    }
    const around = all.slice(Math.max(0, date.index - 150), dateEnd + 150);
    const meeting = MEETING_WORDS.test(around);
    // 「周一 18:35」「tomorrow 10:00」只说明哪天，不说明是约定：没有会议用词也不在主题里时不算。
    if (date.inferred && !meeting && date.index >= subjectEnd) continue;
    let score = 0;
    if (time) score += 3;
    if (meeting) score += 2;
    if (date.index < subjectEnd) score += 2;
    if (NOT_EVENT_WORDS.test(all.slice(Math.max(0, date.index - 40), date.index))) score -= 5;
    // 早于发信时间的日期是往事，不是安排。
    // 没写年份时两个月内的过去日期也算往事（「na schůzce 1.12.」），更早的视为明年。
    const when = new Date(date.y || sentAt.getFullYear(), date.m - 1, date.d);
    if (when < addDays(sentDay, -1) && (date.y || when >= addDays(sentDay, -60))) score -= 4;
    if (score < 3 || (!time && score < 4)) continue;
    if (!best || score > best.score) best = { score, date, time };
  }
  if (!best) return null;
  // 满篇日期的通讯邮件：只认主题里写的那个。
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

  const zone = zoneAfter(all.slice(time.index + time.length), /\p{Script=Han}/u.test(all));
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

/** 只在该时刻邮件时区确实与用户不同时才按邮件时区存。 */
function zoneNote(zone: Zone | null, start: Date, h: number, min: number): { timeZone: string; sourceTime: string } {
  if (!zone) return { timeZone: "", sourceTime: "" };
  const zoneOff = "offset" in zone ? zone.offset : zoneOffset(zone.iana, start.getTime());
  if (zoneOff === -start.getTimezoneOffset()) return { timeZone: "", sourceTime: "" };
  return {
    timeZone: "iana" in zone ? zone.iana : "",
    sourceTime: `${String(h).padStart(2, "0")}:${String(min).padStart(2, "0")} ${zone.label}`,
  };
}

// ---- 日历文件 ----------------------------------------------------------------------------

/** Outlook 与 Exchange 写进 TZID 的 Windows 时区名。 */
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

/** .ics 文件里的第一个事件，给服务器解析不了邀请的邮件用。不展开 RRULE：重复会议只取第一次。 */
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
    if (own?.has(address)) continue; // 读信人自己
    const name = p.params.CN || address;
    if (name && !people.includes(name)) people.push(name);
  }
  if (sender && people.length === 0) people.push(sender);

  // 文件里的 UTC 只是写法：按用户时区显示，不加注。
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
