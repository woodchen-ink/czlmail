/**
 * 在新窗口中打开 (同 Outlook): 一封邮件单独开一个窗口阅读, 或把写信挪到单独的窗口里,
 * 写信时还能在主窗口里翻别的邮件。
 *
 * 窗口由桌面壳建 (desktop/src-tauri/src/window.rs 的 open_popout), 加载的是同一个界面,
 * 地址里带着要显示的内容: `/?popout=message|draft&account=<账号>&id=<邮件或草稿>&label=<窗口标签>`。
 * 草稿 id 为空时是空白的新邮件。
 */
import { api, hasRuntime } from "@/lib/api";
import { isNative } from "@/lib/native-bridge";

export type PopoutKind = "message" | "draft";

export interface PopoutParams {
  kind: PopoutKind;
  accountId: string;
  emailId: string;
  /** 壳给这个窗口的标签, 认出发给自己的关闭请求。 */
  label: string;
}

/** 这个页面是弹出窗口时它要显示的内容; 主窗口为 null。 */
export function popoutParams(search: string = typeof window === "undefined" ? "" : window.location.search): PopoutParams | null {
  const q = new URLSearchParams(search);
  const kind = q.get("popout");
  const accountId = q.get("account") ?? "";
  if ((kind !== "message" && kind !== "draft") || !accountId) return null;
  return { kind, accountId, emailId: q.get("id") ?? "", label: q.get("label") ?? "" };
}

/** 只有桌面壳有独立窗口: 手机壳与浏览器直开 (next dev) 不显示这个入口。 */
export function canOpenWindows(): boolean {
  return hasRuntime() && !isNative();
}

/** 在新窗口中阅读一封邮件; 已经开着时把那个窗口置前。 */
export function openMessageWindow(accountId: string, emailId: string, subject: string): Promise<void> {
  return api.openWindow("message", accountId, emailId, subject);
}

/** 在新窗口中接着写一封草稿 (draftId 为空: 空白的新邮件)。 */
export function openDraftWindow(accountId: string, draftId: string, subject: string): Promise<void> {
  return api.openWindow("draft", accountId, draftId, subject);
}

/* ---------- 交给写信窗口的、草稿本身没有的信息 ---------- */

/** 回复的是哪封、转发的是哪封、References: 存下来的草稿里只有 In-Reply-To。 */
export interface DraftHandoff {
  replyTo?: { accountId: string; emailId: string };
  forwardOf?: { accountId: string; emailId: string };
  references?: string[];
}

const HANDOFF_PREFIX = "czlmail.popout.draft:";
/** 窗口打开一般不到一秒; 留得太久的是没能打开的窗口剩下的, 不再用。 */
const HANDOFF_TTL_MS = 60_000;

/** 两个窗口同源, localStorage 共用: 主窗口写下, 写信窗口打开时取走。 */
export function putDraftHandoff(accountId: string, draftId: string, handoff: DraftHandoff) {
  try {
    localStorage.setItem(HANDOFF_PREFIX + `${accountId}/${draftId}`, JSON.stringify({ at: Date.now(), ...handoff }));
  } catch {
    // 写不进去时写信窗口按草稿自己的 In-Reply-To 找原邮件, 只少了 References。
  }
}

export function takeDraftHandoff(accountId: string, draftId: string): DraftHandoff | null {
  const key = HANDOFF_PREFIX + `${accountId}/${draftId}`;
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return null;
    localStorage.removeItem(key);
    const { at, ...handoff } = JSON.parse(raw) as DraftHandoff & { at?: number };
    return typeof at === "number" && Date.now() - at < HANDOFF_TTL_MS ? handoff : null;
  } catch {
    return null;
  }
}

/* ---------- 窗口之间的通知 ---------- */

/**
 * 弹出窗口里改了邮件 (删除、移动、旗标、发送……) 时告诉主窗口重新加载列表, 不等下一次同步的 mail:changed。
 * 同源的窗口用 BroadcastChannel 互通。
 */
export type WindowMessage =
  | { type: "mail-changed"; accountId: string }
  /** 主窗口请写着这封草稿的窗口露面 (见 focusDraftWindow); 那个窗口回 draft-focused。 */
  | { type: "focus-draft"; label: string }
  | { type: "draft-focused"; label: string };

const CHANNEL = "czlmail.windows";

export function announceMailChanged(accountId: string) {
  post({ type: "mail-changed", accountId });
}

function post(message: WindowMessage) {
  if (typeof BroadcastChannel === "undefined") return;
  const channel = new BroadcastChannel(CHANNEL);
  channel.postMessage(message);
  channel.close();
}

export function onWindowMessage(cb: (message: WindowMessage) => void): () => void {
  if (typeof BroadcastChannel === "undefined") return () => {};
  const channel = new BroadcastChannel(CHANNEL);
  channel.onmessage = (e: MessageEvent<WindowMessage>) => cb(e.data);
  return () => channel.close();
}

/* ---------- 正在独立窗口里写的草稿 ---------- */

/**
 * 写信窗口登记自己正在写哪封草稿 (窗口标签 → 「账号/草稿 id」, 存 localStorage, 各窗口共用)。
 * 主窗口打开草稿前先查: 已经开在某个窗口里就请那个窗口露面, 不在写信面板里再开一份 ——
 * 两处同时编辑, 各自「建新删旧」地保存, 会留下重复的草稿。
 * 草稿每次保存都换 id, 所以不能只靠壳按最初的 id 拼出的窗口标签来认。
 */
const OPEN_DRAFTS_KEY = "czlmail.popout.openDrafts";
/** 窗口应答的时限: 同一台机器上的窗口之间一般几毫秒; 超时的当作窗口已经不在 (崩溃、被强行关掉), 清掉登记。 */
const FOCUS_TIMEOUT_MS = 400;

function readOpenDrafts(): Record<string, string> {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(OPEN_DRAFTS_KEY) ?? "{}");
    if (!v || typeof v !== "object" || Array.isArray(v)) return {};
    return Object.fromEntries(Object.entries(v).filter(([, key]) => typeof key === "string")) as Record<string, string>;
  } catch {
    return {};
  }
}

function writeOpenDrafts(next: Record<string, string>) {
  try {
    if (Object.keys(next).length > 0) localStorage.setItem(OPEN_DRAFTS_KEY, JSON.stringify(next));
    else localStorage.removeItem(OPEN_DRAFTS_KEY);
  } catch {
    // 登记不上时退回原来的行为 (主窗口可能再开一份), 不影响写信。
  }
}

/** 写信窗口登记 (或更新) 自己正在写的草稿; draftId 为空 (还没存过、已丢弃) 时撤销登记。 */
export function claimDraft(label: string, accountId: string, draftId: string) {
  if (!label) return;
  const next = readOpenDrafts();
  if (draftId) next[label] = `${accountId}/${draftId}`;
  else delete next[label];
  writeOpenDrafts(next);
}

/** 写信窗口关闭时撤销登记。 */
export function releaseDraft(label: string) {
  claimDraft(label, "", "");
}

/**
 * 这封草稿正开在某个写信窗口里时请它露面, 返回 true (调用方不要再打开它)。
 * 登记着但窗口没应答的当作窗口已经不在, 清掉登记后返回 false。
 */
export async function focusDraftWindow(accountId: string, draftId: string): Promise<boolean> {
  if (!draftId || typeof BroadcastChannel === "undefined") return false;
  const key = `${accountId}/${draftId}`;
  const label = Object.entries(readOpenDrafts()).find(([, k]) => k === key)?.[0];
  if (!label) return false;
  const answered = await new Promise<boolean>((resolve) => {
    const channel = new BroadcastChannel(CHANNEL);
    const done = (ok: boolean) => {
      clearTimeout(timer);
      channel.close();
      resolve(ok);
    };
    const timer = setTimeout(() => done(false), FOCUS_TIMEOUT_MS);
    channel.onmessage = (e: MessageEvent<WindowMessage>) => {
      if (e.data.type === "draft-focused" && e.data.label === label) done(true);
    };
    channel.postMessage({ type: "focus-draft", label } satisfies WindowMessage);
  });
  if (!answered) releaseDraft(label);
  return answered;
}

/** 写信窗口: 被请露面时把自己唤到前台并应答。返回取消监听的函数。 */
export function answerDraftFocus(label: string, show: () => void): () => void {
  return onWindowMessage((m) => {
    if (m.type !== "focus-draft" || m.label !== label) return;
    show();
    post({ type: "draft-focused", label });
  });
}

/* ---------- 关闭写信窗口 ---------- */

/** 系统要关闭写信窗口 (Alt+F4、任务栏) 时壳发来的后端事件, 参数是窗口标签: 页面存好草稿后自己关。 */
export const CLOSE_REQUESTED_EVENT = "window:close-requested";

/**
 * 界面自绘的关闭按钮 (components/window-controls.tsx) 关窗口之前在 window 上派发的事件, 可以取消:
 * 写信窗口取消它, 先存草稿再关。
 */
export const WINDOW_CLOSE_EVENT = "czlmail:window-close";
