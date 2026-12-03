"use client";

import { useSyncExternalStore } from "react";

/**
 * 删除会话前是否先问一句 (同 Outlook「删除操作将应用到此文件夹中属于此会话的所有项目」)。
 * 对话框里勾「不再询问」或在设置 → 阅读里关掉; 只记在本机 (localStorage), 与快捷键一样是本机偏好。
 */

const KEY = "czlmail.confirmThreadDelete";
const listeners = new Set<() => void>();

export function confirmThreadDelete(): boolean {
  try {
    return localStorage.getItem(KEY) !== "0";
  } catch {
    return true;
  }
}

export function setConfirmThreadDelete(on: boolean) {
  try {
    if (on) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, "0");
  } catch {
    // 存不下时下次照旧询问。
  }
  for (const fn of listeners) fn();
}

function subscribe(fn: () => void) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function useConfirmThreadDelete(): boolean {
  return useSyncExternalStore(subscribe, confirmThreadDelete, () => true);
}
