"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useState } from "react";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";

import { RichEditor } from "@/components/compose/rich-editor";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { api, errorMessage, type Identity, type LibrarySignature } from "@/lib/api";
import { main } from "@/wailsjs/go/models";
import { editorHtmlToEmail, emailHtmlToEditor, htmlToText, isHtmlEmpty, sanitizeInline, textToEditorHtml } from "@/lib/html";
import { cn } from "@/lib/utils";

/**
 * 编辑签名; 设置页与写信面板共用。给 identity 时编辑发件身份的签名 (保存在服务器的身份上),
 * 给 library 时编辑「我的签名」里的一个 (没有 signature 是新建), 多一个名称。
 */
export function SignatureDialog({
  accountId,
  identity,
  library,
  onClose,
  onSaved,
  onUseOnce,
}: {
  accountId?: string;
  identity?: Identity;
  library?: { signature?: LibrarySignature; onSaved: (sig: LibrarySignature) => void };
  onClose: () => void;
  /** 保存到服务器的发件身份后回调, 带上保存的 HTML 与纯文本签名。 */
  onSaved?: (html: string, text: string) => void;
  /** 写信时传入: 服务器不让改这个身份 (2442) 时改为只用在这一封。 */
  onUseOnce?: (html: string) => void;
}) {
  useI18n();
  const initial = library
    ? (library.signature?.html ?? "")
    : identity?.htmlSignature?.trim()
      ? identity.htmlSignature
      : identity?.textSignature
        ? textToEditorHtml(identity.textSignature)
        : "";
  const [name, setName] = useState(library?.signature?.name ?? "");
  // 带内联样式的签名(常见于从其它客户端复制的 HTML 签名)用可视化编辑会丢样式, 默认进源码模式。
  // 可视化编辑保存时给段落写的 margin:0 (editorHtmlToEmail) 不算。
  const ownStyle = initial.replace(/ style="margin: 0px;"/g, "");
  const [mode, setMode] = useState<"visual" | "source">(/style=|<table/i.test(ownStyle) ? "source" : "visual");
  const [html, setHtml] = useState(initial);
  const [busy, setBusy] = useState(false);

  async function save() {
    setBusy(true);
    // 可视化编辑的签名与正文一样: 段落不留间距、空段落占一行, 发出去照此写成内联样式, 收件人看到的与编辑器一致。
    const clean = isHtmlEmpty(html) ? "" : sanitizeInline(mode === "visual" ? editorHtmlToEmail(html) : html);
    if (library) {
      try {
        const saved = await api.saveLibrarySignature(main.LibrarySignature.createFrom({ id: library.signature?.id ?? "", name, html: clean }));
        toast.success(t("签名已保存"));
        library.onSaved(saved);
      } catch (err) {
        toast.error(errorMessage(err));
        setBusy(false);
      }
      return;
    }
    if (!identity || !accountId) return;
    try {
      const text = htmlToText(clean);
      await api.updateSignatureHTML(accountId, identity.id, clean, text);
      toast.success(t("签名已保存"));
      onSaved?.(clean, text);
    } catch (err) {
      if (onUseOnce && /\b2442\b/.test(String(err))) {
        toast.info(t("服务器不允许修改这个发件身份的签名，这个签名只用在这一封。"));
        onUseOnce(clean);
        return;
      }
      toast.error(errorMessage(err));
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{library && !library.signature ? t("新建签名") : t("编辑签名")}</DialogTitle>
        </DialogHeader>
        <div className="flex items-center gap-2">
          {library ? (
            <Input
              autoFocus={!library.signature}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("签名名称，例如「对外」")}
              aria-label={t("签名名称")}
              maxLength={64}
              className="h-8 min-w-0 flex-1"
            />
          ) : (
            <p className="text-muted-foreground min-w-0 flex-1 truncate text-sm">{identity?.email}</p>
          )}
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
                onClick={() => setMode(k)}
                className={cn("rounded-sm px-2.5 py-1", mode === k ? "bg-card shadow-xs" : "text-muted-foreground")}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        {mode === "visual" ? (
          <div className="border-border h-72 overflow-hidden rounded-md border">
            <RichEditor key="visual" content={emailHtmlToEditor(html)} placeholder={t("签名内容")} onChange={setHtml} className="h-full" />
          </div>
        ) : (
          <div className="grid gap-2">
            <Textarea rows={8} value={html} onChange={(e) => setHtml(e.target.value)} className="font-mono text-xs" spellCheck={false} />
            <p className="text-muted-foreground text-xs">{t("预览")}</p>
            <div
              className="czl-signature border-border max-h-48 overflow-auto rounded-md border p-3 text-sm"
              dangerouslySetInnerHTML={{ __html: sanitizeInline(html) }}
            />
          </div>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t("取消")}</Button>
          <Button onClick={save} disabled={busy || (!!library && !name.trim())}>
            {busy && <Loader2 className="size-4 animate-spin" />}
            {t("保存")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
