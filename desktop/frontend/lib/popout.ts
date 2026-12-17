/**
 * 在新窗口中打开 (同 Outlook): 一封邮件单独开一个窗口阅读, 或把写信挪到单独的窗口里,
 * 写信时还能在主窗口里翻别的邮件。
 *
 * 窗口由桌面壳建 (desktop/src-tauri/src/window.rs 的 open_popout), 加载的是同一个界面,
 * 地址里带着要显示的内容: `/?popout=message|draft&account=<账号>&id=<邮件或草稿>&label=<窗口标签>`。
 * 草稿 id 为空时是空白的新邮件。
 */
import { api, hasRuntime } from "@/lib/api";
import { DraftWindows, type DraftWindowMessage } from "@/lib/draft-windows";
import { isNative } from "@/lib/native-bridge";

export { DraftWindows };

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
  | DraftWindowMessage
  /** 主窗口 (刚打开或重新载入) 问一遍: 开着的写信窗口各自再报一次。 */
  | { type: "draft-windows-query" };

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

/* ---------- 开在写信窗口里的草稿 ---------- */

/** 主窗口的写信面板也登记自己开着的草稿, 用这个标签 (壳的 `FocusWindow` 认它, 置前主窗口)。 */
export const MAIN_WINDOW = "main";

/** 写信窗口 (与主窗口的写信面板): 报告自己正在写的草稿 (打开、每次存草稿之后、别的窗口问起时)。 */
export function announceDraftWindow(label: string, accountId: string, ids: string[]) {
  if (!label || !accountId) return;
  post({ type: "draft-window", label, accountId, ids: ids.filter(Boolean) });
}

export function announceDraftWindowClosed(label: string) {
  if (label) post({ type: "draft-window-closed", label });
}

/** 请开着的写信窗口各自再报一次 (主窗口打开时)。 */
export function queryDraftWindows() {
  post({ type: "draft-windows-query" });
}

/**
 * 这封草稿已经开在写信窗口里时把那个窗口置前, 返回 true; 调用方就不再在写信面板里打开它。
 * 窗口其实已经关了 (没来得及报告) 时忘掉它, 返回 false。
 */
export async function focusDraftWindow(registry: DraftWindows, accountId: string, draftId: string): Promise<boolean> {
  const label = registry.labelOf(accountId, draftId);
  if (!label) return false;
  try {
    if (await api.focusWindow(label)) return true;
  } catch {
    // 置前失败时照常在面板里打开。
  }
  registry.forget(label);
  return false;
}

export function onWindowMessage(cb: (message: WindowMessage) => void): () => void {
  if (typeof BroadcastChannel === "undefined") return () => {};
  const channel = new BroadcastChannel(CHANNEL);
  channel.onmessage = (e: MessageEvent<WindowMessage>) => cb(e.data);
  return () => channel.close();
}

/* ---------- 关闭写信窗口 ---------- */

/** 系统要关闭写信窗口 (Alt+F4、任务栏) 时壳发来的后端事件, 参数是窗口标签: 页面存好草稿后自己关。 */
export const CLOSE_REQUESTED_EVENT = "window:close-requested";

/**
 * 界面自绘的关闭按钮 (components/window-controls.tsx) 关窗口之前在 window 上派发的事件, 可以取消:
 * 写信窗口取消它, 先存草稿再关。
 */
export const WINDOW_CLOSE_EVENT = "czlmail:window-close";
