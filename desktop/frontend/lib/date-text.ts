/**
 * How dates are written and read back in the UI language, without touching the i18n state, so the rules can be
 * tested on their own. lib/format.ts passes the current date locale in.
 *
 * One numeric form per language, used everywhere (list, contacts, tasks, files, inputs…): day and month always have
 * two digits so rows line up, the time is always 24-hour.
 *   zh-CN  1970-09-02   09-02
 *   en-US  09/02/1970   09/02
 *   cs-CZ  02.09.1970   02.09.   (Intl gives "02. 09. 1970"; narrow columns, Outlook and Windows write it without spaces)
 *   ru-RU  02.09.1970   02.09
 */

const pad = (n: number) => String(n).padStart(2, "0");

const formats = new Map<string, Intl.DateTimeFormat>();

function numericFormat(locale: string, withYear: boolean): Intl.DateTimeFormat {
  const key = `${locale}|${withYear}`;
  let format = formats.get(key);
  if (!format) {
    format = new Intl.DateTimeFormat(locale, { year: withYear ? "numeric" : undefined, month: "2-digit", day: "2-digit" });
    formats.set(key, format);
  }
  return format;
}

/** Drops the space Intl puts after a dot between numbers: "02. 09. 1970" -> "02.09.1970". */
export function compactDots(text: string): string {
  return text.replace(/\.\s+(?=\d)/g, ".");
}

/** Chinese keeps the hyphenated form; Intl would give 1970/09/02. */
function isChinese(locale: string): boolean {
  return locale.toLowerCase().startsWith("zh");
}

/** The numeric date in the given locale, with or without the year. */
export function formatNumericDate(d: Date, locale: string, withYear = true): string {
  if (isChinese(locale)) {
    const md = `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
    return withYear ? `${d.getFullYear()}-${md}` : md;
  }
  return compactDots(numericFormat(locale, withYear).format(d));
}

/** 24-hour time in every language. */
export function formatTimeOfDay(d: Date): string {
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/**
 * A contact date (JSContact/vCard): "1970-09-02", a date-time, or "--09-02" when the year is not known.
 * Anything else (free text from another client) is shown as it is.
 */
export function formatPartialDate(value: string, locale: string): string {
  const s = value.trim();
  const full = /^(\d{4})-?(\d{2})-?(\d{2})(?:$|T)/.exec(s);
  if (full) {
    const d = new Date(+full[1], +full[2] - 1, +full[3]);
    if (validDay(d, +full[1], +full[2], +full[3])) return formatNumericDate(d, locale, true);
  }
  const noYear = /^--(\d{2})-?(\d{2})$/.exec(s);
  if (noYear) {
    // A leap year so 29 February is a valid day.
    const d = new Date(2000, +noYear[1] - 1, +noYear[2]);
    if (validDay(d, 2000, +noYear[1], +noYear[2])) return formatNumericDate(d, locale, false);
  }
  return s;
}

function validDay(d: Date, y: number, m: number, day: number): boolean {
  return d.getFullYear() === y && d.getMonth() === m - 1 && d.getDate() === day;
}

type Field = "year" | "month" | "day";

/** The order of day, month and year in the locale's numeric date. */
export function dateFieldOrder(locale: string): Field[] {
  if (isChinese(locale)) return ["year", "month", "day"];
  const order = numericFormat(locale, true)
    .formatToParts(new Date(2000, 0, 2))
    .map((p) => p.type)
    .filter((type): type is Field => type === "year" || type === "month" || type === "day");
  return order.length === 3 ? order : ["day", "month", "year"];
}

const fieldLetters: Record<string, Record<Field, string>> = {
  cs: { day: "dd", month: "mm", year: "rrrr" },
  ru: { day: "дд", month: "мм", year: "гггг" },
  zh: { day: "日", month: "月", year: "年" },
};

/** What to type, as a placeholder: "dd.mm.rrrr", "mm/dd/yyyy", "дд.мм.гггг", "年-月-日". */
export function dateInputHint(locale: string, withYear = true): string {
  const letters = fieldLetters[locale.slice(0, 2).toLowerCase()] ?? { day: "dd", month: "mm", year: "yyyy" };
  // Format a date whose numbers cannot be mistaken for each other, then swap them for letters.
  const sample = formatNumericDate(new Date(2033, 10, 22), locale, withYear);
  return sample.replace("2033", letters.year).replace("11", letters.month).replace("22", letters.day);
}

/**
 * Reads a date typed in the locale's order ("2.9.1970", "2. 9. 70", "9/2/1970", "1970-09-02"; an ISO date is always
 * accepted). Returns "YYYY-MM-DD", "--MM-DD" for a day without a year when allowNoYear is set, "" for an empty field,
 * or null when the text is not a date. Without a year and without allowNoYear, the year of `today` is used.
 */
export function parseDateText(text: string, locale: string, options: { allowNoYear?: boolean; today?: Date } = {}): string | null {
  const s = text.trim();
  if (!s) return "";
  const today = options.today ?? new Date();

  const iso = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(s);
  if (iso) return checked(+iso[1], +iso[2], +iso[3]);
  const isoNoYear = /^--(\d{1,2})-(\d{1,2})$/.exec(s);
  if (isoNoYear) return options.allowNoYear ? checkedNoYear(+isoNoYear[1], +isoNoYear[2]) : checked(today.getFullYear(), +isoNoYear[1], +isoNoYear[2]);

  const numbers = s.split(/[^\d]+/).filter(Boolean);
  if (numbers.length < 2 || numbers.length > 3 || /[^\d\s./\-,年月日]/.test(s)) return null;

  const order = dateFieldOrder(locale);
  // A four-digit first number is a year whatever the locale (1970.9.2).
  const fields = numbers.length === 3 && numbers[0].length === 4 ? (["year", "month", "day"] as Field[]) : order.filter((f) => numbers.length === 3 || f !== "year");
  const value: Partial<Record<Field, number>> = {};
  fields.forEach((f, i) => (value[f] = +numbers[i]));
  if (numbers.length === 3 && numbers[fields.indexOf("year")].length === 2) value.year = twoDigitYear(value.year!, today, options.allowNoYear ? 0 : 20);
  if (numbers.length === 3 && numbers[fields.indexOf("year")].length !== 2 && numbers[fields.indexOf("year")].length !== 4) return null;

  if (value.year === undefined) {
    return options.allowNoYear ? checkedNoYear(value.month!, value.day!) : checked(today.getFullYear(), value.month!, value.day!);
  }
  return checked(value.year, value.month!, value.day!);
}

/**
 * 70 -> 1970, 25 -> 2025: the century that puts the year at most `ahead` years in the future. Appointments may be
 * 20 years ahead; birthdays and anniversaries (allowNoYear) are never in the future, so 46 is 1946 there.
 */
function twoDigitYear(yy: number, today: Date, ahead: number): number {
  const year = 2000 + yy;
  return year > today.getFullYear() + ahead ? year - 100 : year;
}

function checked(y: number, m: number, d: number): string | null {
  if (y < 1 || y > 9999) return null;
  const date = new Date(y, m - 1, d);
  date.setFullYear(y);
  if (!validDay(date, y, m, d)) return null;
  return `${String(y).padStart(4, "0")}-${pad(m)}-${pad(d)}`;
}

function checkedNoYear(m: number, d: number): string | null {
  return checked(2000, m, d) ? `--${pad(m)}-${pad(d)}` : null;
}

/** Reads a typed time ("9", "930", "9:30", "9.30", "21 30") as "HH:mm", "" when empty, null when not a time. */
export function parseTimeText(text: string): string | null {
  const s = text.trim();
  if (!s) return "";
  let h: number;
  let m: number;
  const split = /^(\d{1,2})\s*[:.\s]\s*(\d{1,2})$/.exec(s);
  if (split) {
    h = +split[1];
    m = +split[2];
  } else if (/^\d{1,4}$/.test(s)) {
    // 9 -> 09:00, 930 -> 09:30, 1430 -> 14:30
    h = s.length <= 2 ? +s : +s.slice(0, s.length - 2);
    m = s.length <= 2 ? 0 : +s.slice(-2);
  } else {
    return null;
  }
  if (h > 23 || m > 59) return null;
  return `${pad(h)}:${pad(m)}`;
}

/** The value of a native date input ("YYYY-MM-DD") as a local Date, or null. */
export function dateFromValue(value: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!m) return null;
  const d = new Date(+m[1], +m[2] - 1, +m[3]);
  d.setFullYear(+m[1]);
  return validDay(d, +m[1], +m[2], +m[3]) ? d : null;
}

/** Shows a stored value ("YYYY-MM-DD" or "--MM-DD") the way the user types it. */
export function formatDateValue(value: string, locale: string): string {
  if (!value) return "";
  return formatPartialDate(value, locale);
}
