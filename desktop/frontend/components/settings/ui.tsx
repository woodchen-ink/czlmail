"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { createContext, useCallback, useContext, useEffect, useState } from "react";
import { toast } from "sonner";

import { OptionSelect } from "@/components/option-select";
import { cn } from "@/lib/utils";
import { api, errorMessage, type Account, type AppSettings } from "@/lib/api";
import { primaryPersonal, withFeature, type Feature } from "@/lib/account-features";
import { main } from "@/wailsjs/go/models";

/** 手机上顶栏写着的分区名; 内容里同名的标题不再重复。 */
export const PageTitle = createContext("");

export function SectionTitle({ title, desc, small }: { title: string; desc?: React.ReactNode; small?: boolean }) {
  useI18n();
  const shownAbove = useContext(PageTitle) === title;
  if (shownAbove && !desc) return null;
  return (
    <div data-settings-item>
      {!shownAbove && <h2 className={cn("font-semibold", small ? "text-sm" : "text-lg")}>{title}</h2>}
      {desc && <p className="text-muted-foreground mt-1 text-sm leading-relaxed">{desc}</p>}
    </div>
  );
}

export function Card({ children, className }: { children: React.ReactNode; className?: string }) {
  useI18n();
  return <div className={cn("border-border bg-card flex flex-col gap-3 rounded-md border p-4", className)}>{children}</div>;
}

export function Divider() {
  useI18n();
  return <div className="border-border border-t" />;
}

export function Row({ title, desc, children }: { title: React.ReactNode; desc?: React.ReactNode; children: React.ReactNode }) {
  useI18n();
  return (
    <div data-settings-item className="flex items-center gap-4">
      <div className="min-w-0 flex-1">
        <p className="text-sm font-medium">{title}</p>
        {desc && <p className="text-muted-foreground mt-0.5 text-xs leading-relaxed">{desc}</p>}
      </div>
      <div className="flex shrink-0 items-center gap-2">{children}</div>
    </div>
  );
}

export function useSettings(active: boolean) {
  const [settings, setSettings] = useState<AppSettings | null>(null);
  useEffect(() => {
    if (active)
      api
        .getSettings()
        .then(setSettings)
        .catch((err) => toast.error(errorMessage(err)));
  }, [active]);

  async function save(patch: Partial<AppSettings>) {
    if (!settings) return;
    const next = main.AppSettings.createFrom({ ...settings, ...patch });
    setSettings(next);
    try {
      await api.saveSettings(next);
    } catch (err) {
      setSettings(settings);
      toast.error(errorMessage(err));
    }
  }
  return { settings, save };
}

/**
 * 设置页里按账号操作的部分(过滤器、自动回复、文件夹)用的账号选择。默认个人账号。
 * 给了 feature 时只列服务器支持这项功能的账号。
 */
export function useAccounts(active: boolean, feature?: Feature | "scheduled") {
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [accountId, setAccountId] = useState("");

  const load = useCallback(async () => {
    try {
      const all = (await api.listAccounts()) ?? [];
      const list = feature ? withFeature(all, feature) : all;
      setAccounts(list);
      setAccountId((cur) => (cur && list.some((a) => a.id === cur) ? cur : ((primaryPersonal(list) ?? list.find((a) => a.isPersonal) ?? list[0])?.id ?? "")));
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }, [feature]);

  useEffect(() => {
    if (active) load();
  }, [active, load]);

  return { accounts, accountId, setAccountId };
}

export function AccountPicker({
  accounts,
  value,
  onChange,
}: {
  accounts: Account[];
  value: string;
  onChange: (id: string) => void;
}) {
  useI18n();
  if (accounts.length <= 1) return null;
  return (
    <OptionSelect
      value={value}
      onChange={onChange}
      options={accounts.map((a) => [a.id, a.name] as const)}
      className="max-w-56"
      aria-label={t("账号")}
    />
  );
}
