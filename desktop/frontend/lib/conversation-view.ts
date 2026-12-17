"use client";

import { useCallback, useEffect, useState } from "react";

import { Events, api, onEvent } from "@/lib/api";

/**
 * 邮件列表按会话显示还是逐封显示, 同 Outlook 的「按对话显示」: 设置 → 阅读里是所有文件夹的默认,
 * 列表上方的按钮只改当前文件夹 (视图键 → 是否按会话), 存本机; 与默认相同的不记。
 */
const FOLDERS_KEY = "czlmail.conversationFolders";
/** 同一窗口里别处改了单个文件夹的设置 (localStorage 的 storage 事件只发给别的窗口)。 */
const FOLDERS_CHANGED = "czlmail:conversation-folders";

/** 读单独设置过的文件夹; localStorage 不可用或内容不对时当作没有。 */
export function readConversationFolders(): Record<string, boolean> {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(FOLDERS_KEY) ?? "{}");
    if (!v || typeof v !== "object" || Array.isArray(v)) return {};
    return Object.fromEntries(Object.entries(v).filter(([, on]) => typeof on === "boolean")) as Record<string, boolean>;
  } catch {
    return {};
  }
}

function writeConversationFolders(next: Record<string, boolean>) {
  try {
    if (Object.keys(next).length > 0) localStorage.setItem(FOLDERS_KEY, JSON.stringify(next));
    else localStorage.removeItem(FOLDERS_KEY);
  } catch {
    /* Ignore unavailable preference storage. */
  }
  window.dispatchEvent(new Event(FOLDERS_CHANGED));
}

/** 所有文件夹回到设置里的默认。 */
export function clearConversationFolders() {
  writeConversationFolders({});
}

/** 跟随单独设置过的文件夹 (本窗口与别的窗口的修改)。 */
export function useConversationFolders(): Record<string, boolean> {
  const [folders, setFolders] = useState<Record<string, boolean>>({});
  useEffect(() => {
    const load = () => setFolders(readConversationFolders());
    load();
    const onStorage = (e: StorageEvent) => {
      if (e.key === null || e.key === FOLDERS_KEY) load();
    };
    window.addEventListener(FOLDERS_CHANGED, load);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(FOLDERS_CHANGED, load);
      window.removeEventListener("storage", onStorage);
    };
  }, []);
  return folders;
}

/**
 * viewKey 这个文件夹 (或统一视图) 是否按会话显示, 以及只改它的开关。
 * 默认跟着设置 → 阅读 →「按会话显示」; 本机修改与别的设备同步过来时 (都发 settings:changed) 跟着更新。
 */
export function useConversationView(viewKey: string): {
  conversations: boolean;
  setConversations: (on: boolean) => void;
  /** 设置 → 阅读 →「按日期分组」。 */
  dateGroups: boolean;
} {
  const [byDefault, setByDefault] = useState(true);
  const [dateGroups, setDateGroups] = useState(false);
  const folders = useConversationFolders();
  useEffect(() => {
    const load = () =>
      api
        .getSettings()
        .then((s) => {
          setByDefault(s?.conversationView !== false);
          setDateGroups(!!s?.listDateGroups);
        })
        .catch(() => {});
    load();
    return onEvent(Events.settingsChanged, load);
  }, []);
  const conversations = viewKey && typeof folders[viewKey] === "boolean" ? folders[viewKey] : byDefault;
  const setConversations = useCallback(
    (on: boolean) => {
      if (!viewKey) return;
      const next = { ...readConversationFolders() };
      if (on === byDefault) delete next[viewKey];
      else next[viewKey] = on;
      writeConversationFolders(next);
    },
    [viewKey, byDefault],
  );
  return { conversations, setConversations, dateGroups };
}
