"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useMemo, useState } from "react";

import { RichEditor } from "@/components/compose/rich-editor";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Textarea } from "@/components/ui/textarea";
import { blobUrl } from "@/lib/api";
import { editorHtmlToEmail, quoteContent, sanitizeInline, withQuoteContent } from "@/lib/html";
import { cn } from "@/lib/utils";

interface Part {
  blobId: string;
  type: string;
  name: string;
  cid: string;
}

/**
 * 「编辑引用」: 只改这一封的引用 (例如删掉更早的往来, 只留要回复的那段)。
 * 引言行 / 转发信息和外层 div.czl-quote 不动, 编辑的是原文; 可视化编辑会简化原文的格式 (Outlook 的表格、样式),
 * 所以另有 HTML 源码模式。内嵌图片在编辑时换成本地地址才看得到, 存回去时换回 cid:。
 */
export function QuoteDialog({
  quoteHtml,
  accountId,
  inlineParts,
  onClose,
  onSave,
}: {
  quoteHtml: string;
  /** 内嵌图片 blob 所在的账号 (发件账号)。 */
  accountId: string;
  inlineParts: Part[];
  onClose: () => void;
  onSave: (quoteHtml: string) => void;
}) {
  useI18n();
  const urls = useMemo(() => inlineParts.map((p) => ({ cid: `cid:${p.cid}`, url: blobUrl(accountId, p) })), [inlineParts, accountId]);
  const initial = useMemo(() => {
    let html = sanitizeInline(quoteContent(quoteHtml));
    for (const { cid, url } of urls) html = html.split(cid).join(url);
    return html;
  }, [quoteHtml, urls]);
  const [mode, setMode] = useState<"visual" | "source">("visual");
  const [html, setHtml] = useState(initial);
  // 可视化编辑器只在第一次进入时取内容, 之后由它自己维护; 从源码切回来时按源码重建。
  const [editorSeed, setEditorSeed] = useState({ html: initial, rev: 0 });

  function save() {
    // 没改过就不动引用: 原样保存也会经过编辑器的改写。
    if (html === initial) return onClose();
    let content = sanitizeInline(mode === "visual" ? editorHtmlToEmail(html) : html);
    for (const { cid, url } of urls) {
      content = content.split(url.replace(/&/g, "&amp;")).join(cid).split(url).join(cid);
    }
    onSave(withQuoteContent(quoteHtml, content));
  }

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="flex max-h-[85vh] flex-col sm:max-w-3xl">
        <DialogHeader>
          <DialogTitle>{t("编辑引用")}</DialogTitle>
          <DialogDescription>{t("只改这一封的引用，原邮件不变。可视化编辑可能会简化原邮件的格式。")}</DialogDescription>
        </DialogHeader>
        <div className="flex justify-end">
          <div className="bg-muted flex rounded-md p-0.5 text-xs">
            {(
              [
                ["visual", t("可视化")],
                ["source", t("HTML 源码")],
              ] as const
            ).map(([k, label]) => (
              <button
                key={k}
                type="button"
                onClick={() => {
                  if (k === mode) return;
                  if (k === "visual") setEditorSeed((s) => ({ html, rev: s.rev + 1 }));
                  setMode(k);
                }}
                className={cn("rounded-sm px-2.5 py-1", mode === k ? "bg-card shadow-xs" : "text-muted-foreground")}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        {mode === "visual" ? (
          <div className="border-border h-[55vh] overflow-hidden rounded-md border">
            <RichEditor key={editorSeed.rev} content={editorSeed.html} onChange={setHtml} className="h-full" autoFocus />
          </div>
        ) : (
          <Textarea value={html} onChange={(e) => setHtml(e.target.value)} className="h-[55vh] font-mono text-xs" spellCheck={false} />
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t("取消")}
          </Button>
          <Button onClick={save}>{t("保存")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
