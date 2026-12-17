/**
 * 邮件列表按日期分组, 同 Outlook 的「按日期排列」: 今天、昨天、本周早些的各天 (星期几)、上周、两周前、三周前、
 * 本月早些时候、上个月、更早; 列表开头的置顶邮件另成一组。每周从星期一开始。
 * 只算组的键, 名字由界面翻译 (星期几用当前语言的日期格式)。
 */

export type DateGroupKey =
  | "pinned"
  | "future"
  | "today"
  | "yesterday"
  | `weekday:${number}`
  | "lastWeek"
  | "twoWeeksAgo"
  | "threeWeeksAgo"
  | "earlierThisMonth"
  | "lastMonth"
  | "older";

function startOfDay(d: Date): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate());
}

function addDays(d: Date, days: number): Date {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days);
}

/** 一封邮件 (按收件时间) 落在哪一组; now 是当前时刻, 按本地时区算日界。 */
export function dateGroupOf(value: string | Date, now: Date): DateGroupKey {
  const at = typeof value === "string" ? new Date(value) : value;
  const t = at.getTime();
  if (Number.isNaN(t)) return "older";
  const today = startOfDay(now);
  if (t >= addDays(today, 1).getTime()) return "future";
  if (t >= today.getTime()) return "today";
  const yesterday = addDays(today, -1);
  if (t >= yesterday.getTime()) return "yesterday";
  // 本周一 (getDay: 0 = 星期日)。
  const weekStart = addDays(today, -((today.getDay() + 6) % 7));
  if (t >= weekStart.getTime()) return `weekday:${at.getDay()}`;
  if (t >= addDays(weekStart, -7).getTime()) return "lastWeek";
  if (t >= addDays(weekStart, -14).getTime()) return "twoWeeksAgo";
  if (t >= addDays(weekStart, -21).getTime()) return "threeWeeksAgo";
  const monthStart = new Date(today.getFullYear(), today.getMonth(), 1);
  if (t >= monthStart.getTime()) return "earlierThisMonth";
  if (t >= new Date(today.getFullYear(), today.getMonth() - 1, 1).getTime()) return "lastMonth";
  return "older";
}

/**
 * 每一行的组键, 与 rows 一一对应。列表开头连续的置顶行归入「置顶」(文件夹视图把置顶的排在最前,
 * 它们的日期不按顺序); 其余按日期。
 */
export function dateGroups<T>(rows: T[], dateOf: (row: T) => string, pinnedOf: (row: T) => boolean, now: Date): DateGroupKey[] {
  let leadingPinned = true;
  return rows.map((row) => {
    if (leadingPinned && pinnedOf(row)) return "pinned";
    leadingPinned = false;
    return dateGroupOf(dateOf(row), now);
  });
}
