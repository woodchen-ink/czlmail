/**
 * 模块之间的应用内消息，例如在通讯录里点「写邮件」要切到邮件模块并打开写信窗口。
 *
 * 用 window 上的 CustomEvent 而不是把回调一层层传下去：各模块常驻挂载、彼此独立，
 * 只需约定消息名与负载。
 */

import type { EmailDetail } from "@/lib/api";

export type Module = "mail" | "todo" | "calendar" | "contacts" | "files" | "notes" | "assistant" | "settings";

export interface AppMessages {
  navigate: { module: Module };
  compose: { to: string; cc?: string; bcc?: string; subject?: string; body?: string };
  openEmail: { accountId: string; emailId: string };
  /** 在待办模块里打开一个任务 (点了任务提醒)。 */
  openTask: { accountId: string; id: string };
  /** 在邮件模块里显示一封本地解析的 .eml (本机文件或邮件里的 .eml 附件), name 是文件名。 */
  openFileEmail: { detail: EmailDetail; name: string };
  /** 打开一篇笔记(笔记模块可能还没挂载, 见 lib/notes/api 的 requestOpenNote)。 */
  openNote: { vaultId: string; id: string };
  /** 打开设置里的某一页。 */
  openSettings: { section: string };
  /**
   * 切到日历模块, 跳到 day (YYYY-MM-DD), 有 target 时打开这个日程或新建 (右侧面板里点日程、点「+」)。
   * 时间用 ISO 字符串, 消息里不放 Date。
   */
  calendarOpen: { day: string; target?: CalendarOpenTarget };
}

export type CalendarOpenTarget =
  | { kind: "edit"; accountId: string; eventId: string; recurrenceId: string; occurrenceStart?: string }
  | { kind: "new"; start: string; end: string; allDay: boolean; prefill?: EventPrefill };

/** Fields of a new event filled in from elsewhere (an event found in a message). */
export interface EventPrefill {
  title?: string;
  location?: string;
  virtualLocation?: string;
  description?: string;
  /** IANA zone the event is stored in; empty for the user's own zone. */
  timeZone?: string;
  /** accountId/calendarId to preselect. */
  calendar?: string;
}

const PREFIX = "czl:";

export function send<K extends keyof AppMessages>(name: K, detail: AppMessages[K]) {
  window.dispatchEvent(new CustomEvent(PREFIX + name, { detail }));
}

// 「打开这封邮件」可能早于邮件模块订阅发出 (冷启动时点通知 / 链接, 界面一加载就取打开请求),
// 只发事件会丢; 同时记下来, 邮件模块订阅时取走。与 lib/notes/api 的 requestOpenNote 同一做法。
let pendingOpenEmail: AppMessages["openEmail"] | null = null;

export function requestOpenEmail(detail: AppMessages["openEmail"]) {
  pendingOpenEmail = detail;
  send("openEmail", detail);
}

/** 取走尚未处理的「打开邮件」请求, 只返回一次。 */
export function takePendingOpenEmail(): AppMessages["openEmail"] | null {
  const d = pendingOpenEmail;
  pendingOpenEmail = null;
  return d;
}

// 同上: 点任务提醒时待办模块可能还没挂载。
let pendingOpenTask: AppMessages["openTask"] | null = null;

export function requestOpenTask(detail: AppMessages["openTask"]) {
  pendingOpenTask = detail;
  send("openTask", detail);
}

export function takePendingOpenTask(): AppMessages["openTask"] | null {
  const d = pendingOpenTask;
  pendingOpenTask = null;
  return d;
}

// 同上: 冷启动时双击 .eml 打开程序, 请求早于邮件模块订阅。
let pendingFileEmail: AppMessages["openFileEmail"] | null = null;

export function requestOpenFileEmail(detail: AppMessages["openFileEmail"]) {
  pendingFileEmail = detail;
  send("openFileEmail", detail);
}

export function takePendingFileEmail(): AppMessages["openFileEmail"] | null {
  const d = pendingFileEmail;
  pendingFileEmail = null;
  return d;
}

// 同上: 从右侧面板点日程时日历模块可能还没挂载。
let pendingCalendarOpen: AppMessages["calendarOpen"] | null = null;

export function requestCalendarOpen(detail: AppMessages["calendarOpen"]) {
  pendingCalendarOpen = detail;
  send("navigate", { module: "calendar" });
  send("calendarOpen", detail);
}

export function takePendingCalendarOpen(): AppMessages["calendarOpen"] | null {
  const d = pendingCalendarOpen;
  pendingCalendarOpen = null;
  return d;
}

export function listen<K extends keyof AppMessages>(name: K, handler: (detail: AppMessages[K]) => void): () => void {
  const fn = (e: Event) => handler((e as CustomEvent<AppMessages[K]>).detail);
  window.addEventListener(PREFIX + name, fn);
  return () => window.removeEventListener(PREFIX + name, fn);
}
