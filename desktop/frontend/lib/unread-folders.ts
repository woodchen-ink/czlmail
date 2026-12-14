"use client";

import { useEffect, useState } from "react";

import { Events, api, onEvent, type Mailbox } from "@/lib/api";

/**
 * 「未读」看哪些文件夹: 默认是下面几类以外的全部, 用户可以逐个文件夹改 (侧栏右键「未读」→ 选择文件夹)。
 * 只记与默认不同的文件夹 ("账号/文件夹"), 新出现的文件夹照默认处理; 与后端 rust-core/src/app/unread_folders.rs 一致。
 */
export interface UnreadFolders {
  /** 默认不算、但要算进「未读」的文件夹。 */
  include: string[];
  /** 默认算、但不要算进「未读」的文件夹。 */
  exclude: string[];
}

/** 默认不算进「未读」的文件夹类别, 与后端 rust-core/src/app/unread_folders.rs 的 UNREAD_SKIP_KINDS 一致。 */
export const UNREAD_SKIP_KINDS = ["junk", "trash", "sent", "drafts", "scheduled"];

export const unreadFolderKey = (accountId: string, mailboxId: string) => `${accountId}/${mailboxId}`;

export const unreadByDefault = (kind: string) => !UNREAD_SKIP_KINDS.includes(kind);

export const emptyUnreadFolders = (): UnreadFolders => ({ include: [], exclude: [] });

/** 账号里的这个文件夹是否算进「未读」。 */
export function inUnread(sel: UnreadFolders, accountId: string, box: Pick<Mailbox, "id" | "kind">): boolean {
  const key = unreadFolderKey(accountId, box.id);
  return unreadByDefault(box.kind) ? !sel.exclude.includes(key) : sel.include.includes(key);
}

/** 改了任何文件夹 (与默认不同) 时为真。 */
export const unreadFoldersCustomized = (sel: UnreadFolders) => sel.include.length > 0 || sel.exclude.length > 0;

/** 读「未读」的文件夹; 本机修改时 (发 settings:changed) 跟着更新。 */
export function useUnreadFolders(): UnreadFolders {
  const [sel, setSel] = useState<UnreadFolders>(emptyUnreadFolders);
  useEffect(() => {
    const load = () =>
      api
        .getUnreadFolders()
        .then((u) => setSel({ include: u?.include ?? [], exclude: u?.exclude ?? [] }))
        .catch(() => {});
    load();
    return onEvent(Events.settingsChanged, load);
  }, []);
  return sel;
}
