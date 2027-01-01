"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { Fragment, useState } from "react";
import { Check, Loader2, Plus, Signature } from "lucide-react";
import { toast } from "sonner";

import { SignatureDialog } from "@/components/compose/signature-dialog";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { api, errorMessage, type Identity, type LibrarySignature, type SignatureOption } from "@/lib/api";
import { htmlToText, sanitizeInline, textToHtml } from "@/lib/html";
import { cn } from "@/lib/utils";

/** 身份上设的签名, 写成可以直接拼进邮件的 HTML; 没设时为空串。 */
export function signatureOf(i: { htmlSignature?: string; textSignature?: string } | undefined): string {
  if (!i) return "";
  if (i.htmlSignature?.trim()) return sanitizeInline(i.htmlSignature);
  if (i.textSignature?.trim()) return textToHtml(i.textSignature.trim());
  return "";
}

/** 这一封不用所选身份自己的签名时用的签名; from 是借来的那个身份的地址, 只用在这一封的自写签名没有。 */
export interface SignatureOverride {
  html: string;
  from?: string;
  /** 选自「我的签名」时是那个签名的 id 与名称。 */
  libraryId?: string;
  libraryName?: string;
}

/** 正文下方的签名预览; 这一封用的不是所选身份自己的签名时注明。 */
export function SignaturePreview({ html, separator, override }: { html: string; separator: boolean; override: SignatureOverride | null }) {
  useI18n();
  if (!html) return null;
  return (
    <div className="text-muted-foreground px-4 pb-3 text-sm">
      {separator && <p>--</p>}
      <div className="czl-signature" dangerouslySetInnerHTML={{ __html: html }} />
      {override && (
        <p className="mt-1 text-xs">
          {override.from
            ? t("这一封用 {0} 的签名", override.from)
            : override.libraryName
              ? t("这一封用「{0}」签名", override.libraryName)
              : t("这个签名只用在这一封")}
        </p>
      )}
    </div>
  );
}

interface MenuProps {
  /** 发件账号 (本机账号 id)。 */
  accountId: string;
  identity?: Identity;
  override: SignatureOverride | null;
  /** 换成别的签名; null 回到所选身份自己的签名。 */
  onOverride: (o: SignatureOverride | null) => void;
  /** 所选身份的签名在服务器上改好了。 */
  onIdentitySaved: (html: string, text: string) => void;
  /** 代替默认的图标按钮 (手机操作栏里带文字的那格)。 */
  trigger?: React.ReactNode;
}

/**
 * 写信工具条上的「签名」: 不用去设置页就能给所选身份添加 / 编辑签名 (存到服务器的身份上),
 * 这一封借用别的身份的签名 (用共享邮箱回信时带上自己的签名), 再把借来的签名设为所选身份的签名。
 * 服务器不让改身份 (共享邮箱常见) 时签名只用在这一封。
 */
export function SignatureMenu({ accountId, identity, override, onOverride, onIdentitySaved, trigger }: MenuProps) {
  useI18n();
  const [editing, setEditing] = useState(false);
  const [options, setOptions] = useState<SignatureOption[] | null>(null);
  const [library, setLibrary] = useState<LibrarySignature[] | null>(null);
  // 正在编辑的「我的签名」: null 没有在编辑, { signature: undefined } 是新建。
  const [libraryEditing, setLibraryEditing] = useState<{ signature?: LibrarySignature } | null>(null);
  const [saving, setSaving] = useState(false);

  if (!identity) return null;
  const own = signatureOf(identity);
  const others = (options ?? []).filter((o) => !(o.accountId === accountId && o.identityId === identity.id));
  // 按账号分组, 保持后端给的账号顺序。
  const byAccount = others.reduce<{ name: string; list: SignatureOption[] }[]>((acc, o) => {
    const last = acc[acc.length - 1];
    if (last && last.name === o.accountName) last.list.push(o);
    else acc.push({ name: o.accountName, list: [o] });
    return acc;
  }, []);

  function onOpenChange(open: boolean) {
    // 每次打开都重读: 别处 (设置页、另一个写信面板) 可能刚改过签名。
    if (open) {
      api
        .listSignatures()
        .then((list) => setOptions(list ?? []))
        .catch((err) => {
          setOptions([]);
          toast.error(errorMessage(err));
        });
      api
        .listLibrarySignatures()
        .then((list) => setLibrary(list ?? []))
        .catch(() => setLibrary([]));
    } else {
      setOptions(null);
      setLibrary(null);
    }
  }

  /** 把这一封借来的签名存成所选身份的签名。 */
  async function keepAsOwn() {
    if (!override || !identity) return;
    setSaving(true);
    try {
      const text = htmlToText(override.html);
      await api.updateSignatureHTML(accountId, identity.id, override.html, text);
      onIdentitySaved(override.html, text);
      onOverride(null);
      toast.success(t("签名已保存"));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setSaving(false);
    }
  }

  const label = (o: { name?: string; email: string }) => (o.name ? `${o.name} <${o.email}>` : o.email);

  return (
    <>
      <DropdownMenu onOpenChange={onOpenChange}>
        {trigger ? (
          <DropdownMenuTrigger asChild>{trigger}</DropdownMenuTrigger>
        ) : (
        <Tooltip>
          <TooltipTrigger asChild>
            <DropdownMenuTrigger asChild>
              <Button
                variant="ghost"
                size="icon"
                aria-label={t("签名")}
                className={cn("size-8 [&_svg]:size-4", override && "bg-muted text-accent")}
              >
                <Signature />
              </Button>
            </DropdownMenuTrigger>
          </TooltipTrigger>
          <TooltipContent>{t("签名")}</TooltipContent>
        </Tooltip>
        )}
        <DropdownMenuContent align="start" className="max-h-96 w-72 overflow-y-auto">
          <DropdownMenuItem onSelect={() => setEditing(true)}>
            {own ? t("编辑 {0} 的签名", identity.email) : t("给 {0} 添加签名", identity.email)}
          </DropdownMenuItem>
          {override && !override.libraryId && (
            <>
              <DropdownMenuItem disabled={saving} onSelect={() => void keepAsOwn()}>
                {t("把这一封的签名设为 {0} 的签名", identity.email)}
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => onOverride(null)}>{own ? t("改回 {0} 的签名", identity.email) : t("不用这个签名")}</DropdownMenuItem>
            </>
          )}
          {override?.libraryId && (
            <DropdownMenuItem onSelect={() => onOverride(null)}>{own ? t("改回 {0} 的签名", identity.email) : t("不用这个签名")}</DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuLabel>{t("我的签名")}</DropdownMenuLabel>
          {library === null ? (
            <div className="flex justify-center p-2">
              <Loader2 className="text-muted-foreground size-4 animate-spin" />
            </div>
          ) : (
            library.map((s) => (
              <DropdownMenuItem
                key={s.id}
                className="flex-col items-start gap-0"
                onSelect={() => onOverride({ html: sanitizeInline(s.html), libraryId: s.id, libraryName: s.name })}
              >
                <span className="flex w-full items-center gap-1.5">
                  <span className="min-w-0 flex-1 truncate">{s.name}</span>
                  {override?.libraryId === s.id && <Check className="size-3.5" />}
                </span>
                <span className="text-muted-foreground w-full truncate text-xs">{htmlToText(s.html).replace(/\s+/g, " ").trim()}</span>
              </DropdownMenuItem>
            ))
          )}
          {override?.libraryId && library?.some((s) => s.id === override.libraryId) && (
            <DropdownMenuItem onSelect={() => setLibraryEditing({ signature: library.find((s) => s.id === override.libraryId) })}>
              {t("编辑「{0}」", override.libraryName ?? "")}
            </DropdownMenuItem>
          )}
          <DropdownMenuItem onSelect={() => setLibraryEditing({})}>
            <Plus className="size-4" />
            {t("新建签名")}
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuLabel>{t("这一封使用其它签名")}</DropdownMenuLabel>
          {options === null ? (
            <div className="flex justify-center p-2">
              <Loader2 className="text-muted-foreground size-4 animate-spin" />
            </div>
          ) : byAccount.length === 0 ? (
            <p className="text-muted-foreground px-2 py-1.5 text-xs">{t("其它发件身份都没有签名")}</p>
          ) : (
            byAccount.map((g, gi) => (
              <Fragment key={g.name + gi}>
                <DropdownMenuLabel className="text-muted-foreground truncate pt-2 pb-0.5 text-xs font-normal">{g.name}</DropdownMenuLabel>
                {g.list.map((o) => (
                  <DropdownMenuItem
                    key={o.accountId + "/" + o.identityId}
                    className="flex-col items-start gap-0"
                    onSelect={() => onOverride({ html: signatureOf(o), from: o.email })}
                  >
                    <span className="w-full truncate">{label(o)}</span>
                    <span className="text-muted-foreground w-full truncate text-xs">{htmlToText(signatureOf(o)).replace(/\s+/g, " ").trim()}</span>
                  </DropdownMenuItem>
                ))}
              </Fragment>
            ))
          )}
        </DropdownMenuContent>
      </DropdownMenu>

      {libraryEditing && (
        <SignatureDialog
          library={{
            signature: libraryEditing.signature,
            onSaved: (s) => {
              setLibraryEditing(null);
              onOverride({ html: sanitizeInline(s.html), libraryId: s.id, libraryName: s.name });
            },
          }}
          onClose={() => setLibraryEditing(null)}
        />
      )}

      {editing && (
        <SignatureDialog
          accountId={accountId}
          identity={identity}
          onClose={() => setEditing(false)}
          onSaved={(h, text) => {
            setEditing(false);
            onIdentitySaved(h, text);
          }}
          onUseOnce={(h) => {
            setEditing(false);
            onOverride(h ? { html: h } : null);
          }}
        />
      )}
    </>
  );
}
