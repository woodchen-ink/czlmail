/**
 * 邮件搜索的范围, 同 Outlook 搜索框左边的下拉: 当前文件夹、当前文件夹及其子文件夹、当前邮箱、全部邮箱。
 *
 * 选过的范围记在这台机器上 (localStorage), 同 Outlook 一直沿用到下次改; 没选过时为「当前邮箱」——
 * 与没有这个选项之前的行为一致。
 */

export type SearchScopeKind = "folder" | "subfolders" | "account" | "all";

export const SEARCH_SCOPES: SearchScopeKind[] = ["folder", "subfolders", "account", "all"];

const STORAGE_KEY = "czlmail.searchScope";
const DEFAULT_SCOPE: SearchScopeKind = "account";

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

/**
 * 实际用的范围: 统一视图 (全部账号的收件箱、未读、筛选文件夹) 里没有「当前邮箱」, 按全部邮箱搜;
 * 侧栏里按账号展开的行 (view 带 "@账号") 有。
 */
export function effectiveSearchScope(scope: SearchScopeKind, unifiedView: string): SearchScopeKind {
  if (scope === "account" && unifiedView && !unifiedView.includes("@")) return "all";
  return scope;
}
