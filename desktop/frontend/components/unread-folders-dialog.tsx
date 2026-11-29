"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";

import { mailboxIcon, mailboxLabel, mailboxTreeOrder } from "@/components/mailbox-tree";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { accountColor, accountName, useAccountLooks } from "@/lib/account-looks";
import { api, errorMessage, type Account, type Mailbox } from "@/lib/api";
import { inUnread, unreadByDefault, unreadFolderKey, type UnreadFolders } from "@/lib/unread-folders";
import { cn } from "@/lib/utils";

interface Props {
  open: boolean;
  /** 并入「全部账号」的账号, 按侧栏顺序。 */
  accounts: Account[];
  /** 已经读到的文件夹 (侧栏有); 没有的账号打开时自己读。 */
  mailboxesByAccount?: Record<string, Mailbox[]>;
  /** 当前的选择。 */
  value: UnreadFolders;
  onClose: () => void;
}

/** 选「未读」包含哪些文件夹: 每个账号一组, 勾上的文件夹里的未读邮件出现在「未读」里。 */
export function UnreadFoldersDialog(props: Props) {
  // 每次打开从当前的选择重新开始编辑。
  return props.open ? <UnreadFoldersForm {...props} /> : null;
}

function UnreadFoldersForm({ accounts, mailboxesByAccount, value, onClose }: Props) {
  useI18n();
  const looks = useAccountLooks();
  const [draft, setDraft] = useState<UnreadFolders>(() => ({ include: [...value.include], exclude: [...value.exclude] }));
  const [loaded, setLoaded] = useState<Record<string, Mailbox[]>>({});
  const [busy, setBusy] = useState(false);
  // 已经去读过文件夹的账号: 父组件每次渲染都传新的 accounts 数组, 不记下会反复请求。
  const requested = useRef(new Set<string>());
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    for (const acc of accounts) {
      if (mailboxesByAccount?.[acc.id] || requested.current.has(acc.id)) continue;
      requested.current.add(acc.id);
      api
        .listMailboxes(acc.id)
        .then((boxes) => {
          if (mounted.current) setLoaded((cur) => ({ ...cur, [acc.id]: boxes ?? [] }));
        })
        .catch(() => requested.current.delete(acc.id));
    }
  }, [accounts, mailboxesByAccount]);

  const boxesOf = (acc: string) => mailboxesByAccount?.[acc] ?? loaded[acc];

  /** 勾上或去掉一个文件夹: 与默认相同时不记。 */
  function setBox(acc: string, box: Mailbox, on: boolean) {
    setDraft((cur) => {
      const key = unreadFolderKey(acc, box.id);
      const include = cur.include.filter((k) => k !== key);
      const exclude = cur.exclude.filter((k) => k !== key);
      if (unreadByDefault(box.kind)) {
        if (!on) exclude.push(key);
      } else if (on) {
        include.push(key);
      }
      return { include, exclude };
    });
  }

  /** 整个账号只留收件箱。 */
  function onlyInbox(acc: string) {
    for (const box of boxesOf(acc) ?? []) setBox(acc, box, box.kind === "inbox");
  }

  /** 账号回到默认。 */
  function resetAccount(acc: string) {
    const prefix = unreadFolderKey(acc, "");
    setDraft((cur) => ({
      include: cur.include.filter((k) => !k.startsWith(prefix)),
      exclude: cur.exclude.filter((k) => !k.startsWith(prefix)),
    }));
  }

  async function submit() {
    if (busy) return;
    setBusy(true);
    try {
      await api.setUnreadFolders(draft);
      onClose();
    } catch (err) {
      toast.error(errorMessage(err));
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="flex max-h-[90vh] flex-col sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("「未读」包含的文件夹")}</DialogTitle>
          <DialogDescription>
            {t("勾选的文件夹里的未读邮件显示在「未读」里；查找范围为“同「未读」”的筛选文件夹也按这里。默认是除已发送、草稿、垃圾邮件与已删除外的全部文件夹，以后新建的文件夹也按默认处理。只对这台设备生效：筛选文件夹会同步到别的设备，但在那边按那台设备的选择。")}
          </DialogDescription>
        </DialogHeader>

        <div className="-mx-1 flex min-h-0 min-w-0 flex-1 flex-col gap-4 overflow-y-auto px-1">
          {accounts.map((acc) => {
            const boxes = boxesOf(acc.id);
            const color = accountColor(acc.id, looks);
            return (
              <div key={acc.id} role="group" aria-label={accountName(acc, looks)} className="flex min-w-0 flex-col gap-1">
                <div className="flex min-w-0 items-center gap-2">
                  <span
                    aria-hidden
                    className={cn("size-2 shrink-0 rounded-full", !color && "border-muted-foreground/50 border")}
                    style={color ? { backgroundColor: color } : undefined}
                  />
                  <span className="min-w-0 flex-1 truncate text-sm font-medium" title={acc.name}>
                    {accountName(acc, looks)}
                  </span>
                  <Button type="button" variant="ghost" size="sm" className="h-6 px-2 text-xs" onClick={() => onlyInbox(acc.id)} disabled={!boxes}>
                    {t("只在收件箱")}
                  </Button>
                  <Button type="button" variant="ghost" size="sm" className="h-6 px-2 text-xs" onClick={() => resetAccount(acc.id)}>
                    {t("默认")}
                  </Button>
                </div>
                {!boxes ? (
                  <Loader2 className="text-muted-foreground size-4 animate-spin" />
                ) : (
                  mailboxTreeOrder(boxes).map((box) => {
                    const Icon = mailboxIcon(box.kind);
                    return (
                      <label
                        key={box.id}
                        className="hover:bg-secondary/60 flex min-w-0 items-center gap-2 rounded-sm py-0.5 pr-1 text-sm"
                        style={{ paddingLeft: `${box.depth * 1.25 + 0.25}rem` }}
                      >
                        <Checkbox checked={inUnread(draft, acc.id, box)} onCheckedChange={(v) => setBox(acc.id, box, v === true)} />
                        <Icon className="text-muted-foreground size-4 shrink-0" />
                        <span className="min-w-0 flex-1 truncate" title={box.name}>
                          {mailboxLabel(box)}
                        </span>
                        {box.unreadEmails > 0 && (
                          <span className="text-muted-foreground shrink-0 text-xs tabular-nums" title={t("未读邮件")}>
                            {box.unreadEmails}
                          </span>
                        )}
                      </label>
                    );
                  })
                )}
              </div>
            );
          })}
        </div>

        <DialogFooter className="sm:justify-between">
          <Button type="button" variant="ghost" onClick={() => setDraft({ include: [], exclude: [] })}>
            {t("全部恢复默认")}
          </Button>
          <div className="flex gap-2">
            <Button type="button" variant="outline" onClick={onClose}>
              {t("取消")}
            </Button>
            <Button type="button" onClick={() => void submit()} disabled={busy}>
              {busy && <Loader2 className="size-4 animate-spin" />}
              {t("保存")}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
