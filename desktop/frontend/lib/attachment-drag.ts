import { api, errorMessage } from "@/lib/api";
import { t } from "@/lib/i18n";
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

/**
 * 从 dragstart 起跟踪这次按下: held() 表示鼠标还没松开过 (按住期间页面收得到窗口外的松开)。
 * 取消了网页自己的拖动后, 在原处松开会被当成点击 (打开附件、打开邮件), 这一次点击要吞掉。
 */
function trackPress(): () => boolean {
  let held = true;
  const up = () => {
    held = false;
  };
  const click = (e: MouseEvent) => {
    // detail 为 0 的是键盘触发的点击, 与这次拖动无关。
    if (e.detail === 0) return;
    e.preventDefault();
    e.stopPropagation();
    stop();
  };
  // 系统接手拖动后页面收不到松开, 到下一次按下时一并清掉。
  const stop = () => {
    held = false;
    window.removeEventListener("mouseup", up, true);
    window.removeEventListener("click", click, true);
    window.removeEventListener("mousedown", stop, true);
  };
  window.addEventListener("mouseup", up, true);
  window.addEventListener("click", click, true);
  window.addEventListener("mousedown", stop, true);
  return () => held;
}

async function dragOut(accountId: string, emailId: string, blobId: string, held: () => boolean) {
  const outcome = await api.dragAttachment(accountId, emailId, blobId, held());
  if (outcome === "released") toast.info(t("附件已下载好，再拖一次即可放到文件夹"));
}

/** 拖出一个附件 (在 dragstart 里调): 后端先确保已下载, 鼠标一直按着才开始系统的拖动, 放下后才返回。 */
export function dragAttachmentOut(accountId: string, emailId: string, blobId: string) {
  dragOut(accountId, emailId, blobId, trackPress()).catch((err) => toast.error(errorMessage(err)));
}

/**
 * 从邮件列表的附件名标签拖出: 列表只有附件名, 先取邮件详情 (没取过正文时取正文) 找到对应的附件,
 * 同名的按出现顺序对应。取详情期间鼠标已经松开时只下载、不开始拖动。
 */
export function dragListedAttachmentOut(accountId: string, emailId: string, names: string[], index: number) {
  const name = names[index];
  if (!name) return;
  const held = trackPress();
  const nth = names.slice(0, index).filter((n) => n === name).length;
  (async () => {
    let email = await api.getEmail(accountId, emailId);
    if (!email.bodyFetched) email = await api.fetchBody(accountId, emailId);
    const same = (email.attachments ?? []).filter((a) => a.name.trim() === name.trim());
    const att = same.filter((a) => !a.inline)[nth] ?? same[nth];
    if (!att) {
      toast.error(t("没有找到这个附件，请打开邮件后再拖"));
      return;
    }
    await dragOut(accountId, emailId, att.blobId, held);
  })().catch((err) => toast.error(errorMessage(err)));
}
