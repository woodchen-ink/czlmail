"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { KeyRound } from "lucide-react";
import { toast } from "sonner";

import { errorMessage } from "@/lib/api";
import { canDragOutAttachments } from "@/lib/attachment-drag";
import { fileIcon } from "@/lib/file-icon";
import { cn } from "@/lib/utils";

/** 列表行里最多列出的附件名, 其余合成「+N」。 */
const MAX_ATTACHMENTS = 2;

/**
 * 验证码标签: 点击复制。列表行与阅读栏共用, 在列表里不能触发选中整行。
 */
export function OtpChip({ code, size = "sm" }: { code: string; size?: "sm" | "md" | "lg" }) {
  useI18n();
  async function copy(e: React.MouseEvent) {
    e.stopPropagation();
    try {
      await navigator.clipboard.writeText(code);
      toast.success(t("已复制验证码"));
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }
  return (
    <button
      type="button"
      onClick={copy}
      onKeyDown={(e) => e.stopPropagation()}
      title={t("复制验证码")}
      aria-label={t("复制验证码")}
      className={cn(
        "border-border bg-card hover:bg-card-hover inline-flex shrink-0 items-center gap-1 rounded-md border font-mono tabular-nums transition-colors",
        size === "lg" ? "h-9 px-3 text-[15px]" : size === "md" ? "h-7 px-2 text-sm" : "h-5 px-1.5 text-[11px]",
      )}
    >
      <KeyRound className={cn("text-accent shrink-0", size === "sm" ? "size-3" : "size-3.5")} />
      {code}
    </button>
  );
}

/**
 * 附件名标签: 文件名过长时截断主名, 保留扩展名 (发票、报表常常只靠扩展名区分)。
 * 给了 onDragOut 时 (Windows 桌面) 标签能直接拖到资源管理器的文件夹、桌面, 不拖动所在的邮件行。
 */
export function AttachmentChips({ names, onDragOut }: { names: string[]; onDragOut?: (index: number) => void }) {
  useI18n();
  const dragOut = !!onDragOut && canDragOutAttachments();
  const shown = names.slice(0, MAX_ATTACHMENTS);
  const rest = names.length - shown.length;
  return (
    <>
      {shown.map((name, i) => {
        const dot = name.lastIndexOf(".");
        const ext = dot > 0 && name.length - dot <= 6 ? name.slice(dot) : "";
        const base = ext ? name.slice(0, dot) : name;
        const { icon: Icon, className: iconClass } = fileIcon(name);
        return (
          <span
            key={i}
            title={dragOut ? t("{0}\n拖到文件夹保存", name) : name}
            draggable={dragOut || undefined}
            onDragStart={
              dragOut
                ? (e) => {
                    // 换成系统的文件拖动 (资源管理器才接得住), 也不让所在的邮件行开始拖到文件夹。
                    e.preventDefault();
                    e.stopPropagation();
                    onDragOut?.(i);
                  }
                : undefined
            }
            className="border-border bg-card text-muted-foreground inline-flex h-5 max-w-40 min-w-0 shrink items-center gap-1 rounded-md border px-1.5 text-[11px]"
          >
            <Icon className={cn("size-3 shrink-0", iconClass)} />
            <span className="min-w-0 truncate">{base}</span>
            {ext && <span className="shrink-0">{ext}</span>}
          </span>
        );
      })}
      {rest > 0 && (
        <span
          className="text-muted-foreground shrink-0 text-[11px] tabular-nums"
          title={names.slice(MAX_ATTACHMENTS).join("\n")}
          aria-label={t("另有 {0} 个附件", rest)}
        >
          +{rest}
        </span>
      )}
    </>
  );
}
