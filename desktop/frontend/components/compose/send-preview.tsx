"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { EmailBody } from "@/components/email-body";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { useAppearance } from "@/lib/theme";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** buildRequest() 拼好的 HTML (正文 + 签名 + 引用), 与发出去的一模一样。 */
  html: string;
  /** cid → 本地预览地址: 引用里的内嵌图片在发出的邮件里是 cid:, 预览时换成本地地址。 */
  inlineImages: Record<string, string>;
  from: string;
  to: string;
  cc: string;
  bcc: string;
  subject: string;
  attachments: string[];
}

/**
 * 「预览发出的邮件」: 把发送时拼好的整封 HTML 放进阅读栏同一个沙箱 iframe (EmailBody) 里显示,
 * 收件人看到的就是这个样子。写信面板里正文、签名、引用是分开显示的, 这里合在一起看。
 */
export function SendPreviewDialog({ open, onOpenChange, html, inlineImages, from, to, cc, bcc, subject, attachments }: Props) {
  useI18n();
  const { bodyMode } = useAppearance();
  const rows: [string, string][] = [
    [t("发件人"), from],
    [t("收件人"), to],
    [t("抄送"), cc],
    [t("密送"), bcc],
    [t("主题"), subject],
    [t("附件"), attachments.join(", ")],
  ];
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex h-[85vh] flex-col gap-3 sm:max-w-4xl">
        <DialogHeader>
          <DialogTitle>{t("预览发出的邮件")}</DialogTitle>
        </DialogHeader>
        <dl className="border-border grid shrink-0 grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 border-b pb-3 text-sm">
          {rows
            .filter(([, value]) => value.trim())
            .map(([label, value]) => (
              <div key={label} className="contents">
                <dt className="text-muted-foreground">{label}</dt>
                <dd className="min-w-0 break-words">{value}</dd>
              </div>
            ))}
        </dl>
        {/* 滚动条位置固定留出: 否则正文变高出现竖向滚动条后可用宽度变窄, 按原宽度排好的正文会多出一条横向滚动条。 */}
        <div className="min-h-0 flex-1 overflow-auto [scrollbar-gutter:stable]">
          {open && (
            <EmailBody
              html={html}
              text=""
              senderEmail=""
              // 自己写的信: 签名里的远程图片 (如公司 logo) 照常显示, 与收件人看到的一致; 仍经 /czl-remote 代理加载。
              senderTrusted
              onTrustSender={() => {}}
              mode={bodyMode}
              inlineImages={inlineImages}
            />
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
