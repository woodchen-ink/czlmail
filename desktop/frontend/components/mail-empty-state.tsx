"use client";

import { Mu } from "@/components/mascot/mu";
import { useI18n } from "@/components/locale-provider";
import { t } from "@/lib/i18n";

/**
 * 邮件列表的空状态 (首次同步未完成、上游异常由 MailSyncState / UpstreamState 负责, 不走这里)。
 * 收件箱空时放吉祥物 Mu (常驻待命, 可点彩蛋); 其余场景只有文字。
 */
export function MailEmptyState({ kind, searching, unreadOnly }: { kind: string; searching: boolean; unreadOnly: boolean }) {
  useI18n();

  if (searching) {
    return <Message title={t("没有找到相关邮件")} hint={t("换个关键词，或在搜索条件里放宽条件与搜索范围。")} />;
  }
  if (unreadOnly) {
    return <Message title={t("未读邮件都看完了")} />;
  }
  if (kind === "inbox") {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
        <Mu scale={3} />
        <div className="space-y-1">
          <p className="text-sm font-medium">{t("收件箱是空的")}</p>
          <p className="text-muted-foreground text-xs">{t("新邮件到了会出现在这里。")}</p>
        </div>
      </div>
    );
  }
  return <Message title={t("这个文件夹里还没有邮件")} />;
}

function Message({ title, hint }: { title: string; hint?: string }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-1 px-6 text-center">
      <p className="text-muted-foreground text-sm">{title}</p>
      {hint && <p className="text-muted-foreground text-xs">{hint}</p>}
    </div>
  );
}
