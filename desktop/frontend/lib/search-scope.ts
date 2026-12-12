/**
 * 邮件搜索的范围与搜索面板的条件。
 *
 * 范围即面板里的「搜索范围」: 当前文件夹、当前文件夹及其子文件夹、当前邮箱、除垃圾邮件与已删除外的全部文件夹、全部邮箱。
 * 选过的范围记在这台机器上 (localStorage), 沿用到下次改; 没选过时为「除垃圾邮件与已删除外」——
 * 搜索结果不该被垃圾邮件与删掉的邮件占满。其余条件只在本次运行里有效, 不存。
 */

import type { SearchScope } from "@/lib/api";

export type SearchScopeKind = "folder" | "subfolders" | "account" | "nojunk" | "all";

export const SEARCH_SCOPES: SearchScopeKind[] = ["folder", "subfolders", "account", "nojunk", "all"];

const STORAGE_KEY = "czlmail.searchScope";
const DEFAULT_SCOPE: SearchScopeKind = "nojunk";

function isScope(v: unknown): v is SearchScopeKind {
  return typeof v === "string" && (SEARCH_SCOPES as string[]).includes(v);
}

let current: SearchScopeKind | null = null;
const listeners = new Set<() => void>();

function load(): SearchScopeKind {
  try {
    const v = localStorage.getItem(STORAGE_KEY);
    if (isScope(v)) return v;
  } catch {
    // 读不到存储时用默认值。
  }
  return DEFAULT_SCOPE;
}

/** 这台机器上选的范围, 供 useSyncExternalStore 读取。 */
export function searchScope(): SearchScopeKind {
  if (current === null) current = load();
  return current;
}

/** 预渲染时读不到存储, 先用默认值, 挂载后再换成存下的。 */
export function defaultSearchScope(): SearchScopeKind {
  return DEFAULT_SCOPE;
}

export function subscribeSearchScope(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function setSearchScope(scope: SearchScopeKind) {
  current = scope;
  try {
    if (scope === DEFAULT_SCOPE) localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, scope);
  } catch {
    // 存不了时这次会话里仍然生效。
  }
  for (const fn of listeners) fn();
}

/** 统一视图 (全部账号的收件箱、未读、筛选文件夹) 里没有「当前邮箱」; 侧栏里按账号展开的行 (view 带 "@账号") 有。 */
export function hasCurrentMailbox(unifiedView: string): boolean {
  return !unifiedView || unifiedView.includes("@");
}

/** 实际用的范围: 没有当前邮箱时「当前邮箱」按全部邮箱搜。 */
export function effectiveSearchScope(scope: SearchScopeKind, unifiedView: string): SearchScopeKind {
  return scope === "account" && !hasCurrentMailbox(unifiedView) ? "all" : scope;
}

export type DatePreset = "any" | "7" | "30" | "365" | "custom";
export type SizePreset = "any" | "larger" | "smaller";

/** 搜索面板的条件; 空串、false、"any" 都表示不限。 */
export type SearchFilters = {
  /** 未读 / 已读 两个快速筛选互斥。 */
  read: "" | "unread" | "read";
  flagged: boolean;
  attachment: boolean;
  untagged: boolean;
  from: string;
  to: string;
  subject: string;
  body: string;
  date: DatePreset;
  /** 自定义日期范围的起止 (YYYY-MM-DD), 两头都含。 */
  after: string;
  before: string;
  size: SizePreset;
  /** 大于 / 小于多少 MB。 */
  sizeMb: string;
};

export const EMPTY_FILTERS: SearchFilters = {
  read: "",
  flagged: false,
  attachment: false,
  untagged: false,
  from: "",
  to: "",
  subject: "",
  body: "",
  date: "any",
  after: "",
  before: "",
  size: "any",
  sizeMb: "",
};

function sizeBytes(f: SearchFilters): number {
  const mb = Number(f.sizeMb.replace(",", "."));
  return f.size !== "any" && Number.isFinite(mb) && mb > 0 ? Math.round(mb * 1024 * 1024) : 0;
}

/** 设了几个条件 (筛选按钮据此显示为开启)。 */
export function activeFilterCount(f: SearchFilters): number {
  let n = 0;
  if (f.read) n++;
  if (f.flagged) n++;
  if (f.attachment) n++;
  if (f.untagged) n++;
  for (const s of [f.from, f.to, f.subject, f.body]) if (s.trim()) n++;
  if (f.date !== "any" && f.date !== "custom") n++;
  if (f.date === "custom" && (f.after || f.before)) n++;
  if (sizeBytes(f) > 0) n++;
  return n;
}

/** 本机时区的 YYYY-MM-DD。 */
function localDate(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export type SearchConditions = Omit<SearchScope, "kind" | "view" | "accountId" | "mailboxId">;

/**
 * 面板条件换成后端 SearchScope 的字段。
 * 「无标签」传入全部标签的关键字: 服务器与本地缓存都分不出哪些关键字是标签。
 */
export function filterConditions(f: SearchFilters, tagKeywords: string[], now = new Date()): SearchConditions {
  let after = "";
  let before = "";
  if (f.date === "custom") {
    after = f.after;
    before = f.before;
  } else if (f.date !== "any") {
    const d = new Date(now);
    d.setDate(d.getDate() - Number(f.date));
    after = localDate(d);
  }
  const bytes = sizeBytes(f);
  return {
    from: f.from.trim(),
    to: f.to.trim(),
    subject: f.subject.trim(),
    body: f.body.trim(),
    after,
    before,
    minSize: f.size === "larger" ? bytes : 0,
    maxSize: f.size === "smaller" ? bytes : 0,
    unread: f.read === "unread",
    read: f.read === "read",
    flagged: f.flagged,
    attachment: f.attachment,
    notKeywords: f.untagged ? tagKeywords : [],
  };
}
