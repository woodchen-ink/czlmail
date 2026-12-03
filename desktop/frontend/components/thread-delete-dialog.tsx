"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useId, useRef, useState } from "react";

import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Checkbox } from "@/components/ui/checkbox";
import { setConfirmThreadDelete } from "@/lib/delete-prefs";

/**
 * 删除会话行之前的询问, 同 Outlook: 删除的是会话在本文件夹里的全部邮件, 不只是行上显示的最新一封。
 * 勾「不再询问」后确认, 以后直接删除 (设置 → 阅读里可以重新打开)。
 */
export function ThreadDeleteDialog({ count, onDone }: { count: number; onDone: (ok: boolean) => void }) {
  useI18n();
  const [dontAsk, setDontAsk] = useState(false);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const checkboxId = useId();
  // 关闭时 onOpenChange 与按钮的 onClick 都会到, 只回答一次。
  const answered = useRef(false);
  const answer = (ok: boolean) => {
    if (answered.current) return;
    answered.current = true;
    if (ok && dontAsk) setConfirmThreadDelete(false);
    onDone(ok);
  };
  return (
    <AlertDialog open onOpenChange={(open) => !open && answer(false)}>
      <AlertDialogContent
        onOpenAutoFocus={(e) => {
          // 默认按钮是「删除」(同 Outlook): Delete 再按 Enter 就删掉。
          e.preventDefault();
          confirmRef.current?.focus();
        }}
      >
        <AlertDialogHeader>
          <AlertDialogTitle>{t("删除整个会话")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("删除会作用于这个文件夹里属于该会话的全部邮件（{0} 封）。", count)}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <div className="flex items-center gap-2">
          <Checkbox id={checkboxId} checked={dontAsk} onCheckedChange={(v) => setDontAsk(v === true)} />
          <label htmlFor={checkboxId} className="text-sm">
            {t("以后不再询问")}
          </label>
        </div>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={() => answer(false)}>{t("取消")}</AlertDialogCancel>
          <AlertDialogAction ref={confirmRef} variant="destructive" onClick={() => answer(true)}>
            {t("删除这些邮件")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
