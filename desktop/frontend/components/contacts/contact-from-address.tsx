"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";

import { ContactEditor, emptyContact } from "@/components/contacts/contact-editor";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { api, errorMessage, type Account, type AddressBook, type ContactForm, type ContactSummary } from "@/lib/api";
import { primaryPersonal, withFeature } from "@/lib/account-features";

const TRUSTED = "Trusted Senders";

/** 邮件里点开的一个地址: 已在通讯录里时带上那位联系人。 */
export interface AddressContactTarget {
  email: string;
  name?: string;
  /** 这封邮件所在的账号: 新建时优先存进它的通讯录。 */
  accountId?: string;
  existing?: { accountId: string; id: string };
}

/** 在通讯录里找这个地址, 有几位时优先这封邮件所在账号里的那位。 */
export async function findAddressContact(email: string, accountId?: string): Promise<ContactSummary | undefined> {
  const list = (await api.contactsWithEmail(email)) ?? [];
  return list.find((c) => c.accountId === accountId) ?? list[0];
}

/** 地址的显示名拆成名和姓: 「Novák, Jan」是姓在前, 否则最后一个词当姓 (同 Outlook 的「添加到联系人」)。 */
export function splitDisplayName(name: string, email: string): { given: string; surname: string } {
  const n = name.trim().replace(/^["']+|["']+$/g, "").trim();
  if (!n || n.toLowerCase() === email.trim().toLowerCase() || n.includes("@")) return { given: "", surname: "" };
  const comma = n.indexOf(",");
  if (comma > 0) return { given: n.slice(comma + 1).trim(), surname: n.slice(0, comma).trim() };
  const parts = n.split(/\s+/);
  if (parts.length === 1) return { given: n, surname: "" };
  return { given: parts.slice(0, -1).join(" "), surname: parts[parts.length - 1] };
}

/**
 * 从邮件里的发件人、收件人直接新建或编辑联系人, 不离开邮件: 表单与通讯录模块是同一个,
 * 放在对话框里。新建时预填地址和显示名, 存进这封邮件所在账号的默认通讯录 (没有时用主账号的)。
 */
export function ContactFromAddressDialog({ target, onClose }: { target: AddressContactTarget | null; onClose: () => void }) {
  useI18n();
  // 取到的表单记着是给哪个地址的: 换了地址 (或关掉再开) 时旧表单不再显示, 不用在 effect 里先清空。
  const [loaded, setLoaded] = useState<{
    for: AddressContactTarget;
    form: ContactForm;
    books: AddressBook[];
    accounts: Account[];
    all: ContactSummary[];
  } | null>(null);

  useEffect(() => {
    if (!target) return;
    let cancelled = false;
    (async () => {
      try {
        const [accs, list, everyone] = await Promise.all([api.listAccounts(), api.listAddressBooks(), api.listContacts("", "", "")]);
        const accounts = withFeature(accs ?? [], "contacts");
        const ids = new Set(accounts.map((a) => a.id));
        const books = (list ?? []).filter((b) => ids.has(b.accountId) && b.name !== TRUSTED);
        let form: ContactForm | null;
        if (target.existing) {
          form = await api.getContact(target.existing.accountId, target.existing.id);
        } else {
          const writable = books.filter((b) => !b.myRights || b.myRights.mayWrite);
          const pick = (accountId?: string) =>
            accountId ? (writable.find((b) => b.accountId === accountId && b.isDefault) ?? writable.find((b) => b.accountId === accountId)) : undefined;
          const book = pick(target.accountId) ?? pick(primaryPersonal(accounts)?.id) ?? writable[0];
          if (!book) {
            toast.error(t("没有可写入的通讯录，请先新建通讯录"));
            onClose();
            return;
          }
          form = emptyContact("individual", book.accountId, book.id, target.email);
          const { given, surname } = splitDisplayName(target.name ?? "", target.email);
          form.given = given;
          form.surname = surname;
        }
        if (cancelled) return;
        if (!form) {
          onClose();
          return;
        }
        setLoaded({ for: target, form, books, accounts, all: everyone ?? [] });
      } catch (err) {
        if (cancelled) return;
        toast.error(errorMessage(err));
        onClose();
      }
    })();
    return () => {
      cancelled = true;
    };
    // target 换了才重新取; onClose 每次渲染都是新函数。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target]);

  const state = loaded && loaded.for === target ? loaded : null;
  const keywords = state ? [...new Set(state.all.flatMap((c) => c.keywords ?? []))].sort((a, b) => a.localeCompare(b)) : [];

  return (
    <Dialog open={target !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent showCloseButton={false} className="flex h-[min(85vh,52rem)] flex-col gap-0 overflow-hidden p-0 sm:max-w-2xl">
        <DialogTitle className="sr-only">{target?.existing ? t("编辑联系人") : t("新建联系人")}</DialogTitle>
        {state ? (
          <ContactEditor
            key={`${state.form.accountId}/${state.form.id || "new"}`}
            initial={state.form}
            books={state.books}
            accounts={state.accounts}
            candidates={state.all}
            allKeywords={keywords}
            onCancel={onClose}
            onSaved={onClose}
          />
        ) : (
          <div className="text-muted-foreground flex flex-1 items-center justify-center">
            <Loader2 className="size-5 animate-spin" />
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
