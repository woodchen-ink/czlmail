"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useState, type ReactNode } from "react";
import { Copy, Send, UserPen, UserPlus } from "lucide-react";
import { toast } from "sonner";

import { ContactFromAddressDialog, findAddressContact, type AddressContactTarget } from "@/components/contacts/contact-from-address";
import { SenderAvatar } from "@/components/sender-avatar";
import { Button } from "@/components/ui/button";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { api, errorMessage, type Address, type ContactSummary } from "@/lib/api";
import { withFeature } from "@/lib/account-features";
import { send } from "@/lib/app-bus";
import { displayAddress } from "@/lib/format";
import { cn } from "@/lib/utils";

/** 点开时查到的通讯录状态: 没有账号支持通讯录时不给「添加到通讯录」。 */
type ContactState = { loading: true } | { loading: false; available: boolean; contact?: ContactSummary };

/**
 * 收件人一栏里的一个地址：自己的显示「我」，点开看完整地址并可复制、写信，
 * 以及把对方添加到通讯录或编辑已有的联系人 (同 Outlook 点联系人卡片)。
 * 名字（尤其是「我」）看不出是哪个邮箱，别名、共享账号多的时候要能随手点开确认。
 */
export function AddressChip({
  address,
  own,
  showOwnAddress,
  accountId,
  label: labelOverride,
  className,
}: {
  address: Address;
  own: boolean;
  /** 「我」后面带上是哪个地址 (自己有多个地址时)。 */
  showOwnAddress?: boolean;
  /** 这封邮件所在的账号: 新建联系人时优先存进它的通讯录。 */
  accountId?: string;
  /** 代替默认显示的名字 (发件人一行照旧显示全名, 不显示「我」)。 */
  label?: ReactNode;
  className?: string;
}) {
  useI18n();
  const email = address.email ?? "";
  const [contact, setContact] = useState<ContactState>({ loading: true });
  const [editing, setEditing] = useState<AddressContactTarget | null>(null);
  const [open, setOpen] = useState(false);
  // 带上的地址用次一档字色, 「我」仍是一眼看到的那个字。
  const label =
    labelOverride ??
    (!own ? (
      displayAddress(address)
    ) : showOwnAddress && email ? (
      <>
        {t("我")} <span className="text-muted-foreground">({email})</span>
      </>
    ) : (
      t("我")
    ));

  async function copy() {
    try {
      await navigator.clipboard.writeText(email);
      toast.success(t("已复制邮箱地址"));
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  // 每次点开都重新查: 联系人可能刚在通讯录里改过。
  async function lookup() {
    if (own || !email) return;
    setContact({ loading: true });
    try {
      const [accs, found] = await Promise.all([api.listAccounts(), findAddressContact(email, accountId)]);
      setContact({ loading: false, available: withFeature(accs ?? [], "contacts").length > 0, contact: found });
    } catch {
      setContact({ loading: false, available: false });
    }
  }

  const existing = !contact.loading ? contact.contact : undefined;

  return (
    <>
      <Popover
        open={open}
        onOpenChange={(o) => {
          setOpen(o);
          if (o) lookup();
        }}
      >
        <PopoverTrigger asChild>
          <button type="button" className={cn("text-accent hover:underline", className)} title={email}>
            {label}
          </button>
        </PopoverTrigger>
        <PopoverContent align="start" className="w-auto max-w-sm min-w-72 p-0">
          <div className="flex items-center gap-3 p-3">
            <SenderAvatar email={email} name={existing?.displayName || address.name} className="size-10" />
            <div className="min-w-0">
              {(existing?.displayName || address.name) && (
                <p className="truncate text-sm font-medium">{existing?.displayName || address.name}</p>
              )}
              <p className={existing?.displayName || address.name ? "text-muted-foreground truncate text-xs" : "truncate text-sm font-medium"}>
                {email}
              </p>
            </div>
          </div>
          <div className="border-border flex flex-wrap gap-1 border-t p-1.5">
            <Button variant="ghost" size="sm" className="h-7" onClick={copy}>
              <Copy className="size-3.5" />
              {t("复制")}</Button>
            {!own && (
              <Button variant="ghost" size="sm" className="h-7" onClick={() => send("compose", { to: email })}>
                <Send className="size-3.5" />
                {t("写邮件")}</Button>
            )}
            {!own && email && (contact.loading || contact.available) && (
              <Button
                variant="ghost"
                size="sm"
                className="h-7"
                disabled={contact.loading}
                onClick={() => {
                  setOpen(false);
                  setEditing({
                    email,
                    name: address.name,
                    accountId,
                    existing: existing ? { accountId: existing.accountId, id: existing.id } : undefined,
                  });
                }}
              >
                {existing ? <UserPen className="size-3.5" /> : <UserPlus className="size-3.5" />}
                {existing ? t("编辑联系人") : t("添加到通讯录")}</Button>
            )}
          </div>
        </PopoverContent>
      </Popover>
      <ContactFromAddressDialog target={editing} onClose={() => setEditing(null)} />
    </>
  );
}
