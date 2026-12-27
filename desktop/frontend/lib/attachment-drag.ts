import { api, errorMessage } from "@/lib/api";
import { isNative } from "@/lib/native-bridge";
import { toast } from "sonner";

/**
 * 附件能否直接拖到资源管理器的文件夹、桌面 (桌面壳把文件交给系统拖动, 目前只有 Windows)。
 * 浏览器里开发时没有壳, 手机上没有拖动。
 */
export function canDragOutAttachments(): boolean {
  if (typeof window === "undefined" || isNative()) return false;
  const w = window as unknown as { go?: unknown };
  return !!w.go && /Win/.test(navigator.platform);
}

/** 拖出一个附件: 后端先确保已下载, 鼠标还按着就开始系统的拖动, 放下后才返回。 */
export function dragAttachmentOut(accountId: string, emailId: string, blobId: string) {
  api.dragAttachment(accountId, emailId, blobId).catch((err) => toast.error(errorMessage(err)));
}

/**
 * 从邮件列表的附件名标签拖出: 列表只有附件名, 先取邮件详情 (没取过正文时取正文) 找到对应的附件,
 * 同名的按出现顺序对应。取详情期间鼠标已经松开时后端不会开始拖动。
 */
export function dragListedAttachmentOut(accountId: string, emailId: string, names: string[], index: number) {
  const name = names[index];
  if (!name) return;
  const nth = names.slice(0, index).filter((n) => n === name).length;
  (async () => {
    let email = await api.getEmail(accountId, emailId);
    if (!email.bodyFetched) email = await api.fetchBody(accountId, emailId);
    const same = (email.attachments ?? []).filter((a) => a.name.trim() === name.trim());
    const att = same.filter((a) => !a.inline)[nth] ?? same[nth];
    if (!att) return;
    await api.dragAttachment(accountId, emailId, att.blobId);
  })().catch((err) => toast.error(errorMessage(err)));
}
