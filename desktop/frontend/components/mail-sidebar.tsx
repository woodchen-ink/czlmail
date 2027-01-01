"use client";

import { t, tContext } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { Fragment, useEffect, useState } from "react";
import { toast } from "sonner";
import { ChevronDown, Download, ExternalLink, FolderSearch, ListChecks, MailOpen, MailWarning, Pencil, Plus, Trash2, UserRound } from "lucide-react";

import { accountColor, accountName, signInLookKey, type AccountLooks } from "@/lib/account-looks";
import type { FavoriteFolder } from "@/lib/favorite-folders";

import { FolderDialog, type FolderAction } from "@/components/folder-dialog";
import { SmartFolderDialog } from "@/components/smart-folder-dialog";
import { UnreadFoldersDialog } from "@/components/unread-folders-dialog";
import { inUnread, useUnreadFolders } from "@/lib/unread-folders";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuLabel,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import {
  emptySmartFolder,
  smartView,
  useSmartFolderCounts,
  viewForAccount,
  type SmartFolder,
} from "@/lib/smart-folders";

import {
  FolderButton,
  KIND_ORDER,
  MailboxRow,
  MailboxTree,
  inboxUnread,
  mailboxColor,
  mailboxIcon,
  mailboxLabel,
  type FolderMenuAction,
} from "@/components/mailbox-tree";
import { SidebarSkeleton } from "@/components/mail-sync-state";
import { UnreadBadge } from "@/components/unread-badge";
import { UpstreamBadge } from "@/components/upstream-status";
import { openExternal } from "@/lib/external";
import { upstreamKind } from "@/lib/upstream";
import { cn } from "@/lib/utils";
import { MAIL_SIDEBAR_ROW_HEIGHT } from "@/lib/mail-toolbar-layout";
import { draggedEmails, onEmailDrag } from "@/lib/email-drag";
import { Events, api, errorMessage, onEvent, type Account, type Mailbox, type PullStatus } from "@/lib/api";

interface Props {
  accounts: Account[];
  mailboxesByAccount: Record<string, Mailbox[]>;
  accountId: string;
  mailboxId: string;
  onSelect: (accountId: string, mailboxId: string) => void;
  /** 当前打开的统一视图(文件夹类别或 unread), 空串表示在看某个账号的文件夹。 */
  unified: string;
  onSelectUnified: (view: string) => void;
  /** 文件夹结构变化后刷新该账号的文件夹列表。 */
  onMailboxesChanged: (accountId: string) => void;
  /** 右键菜单里涉及邮件列表的操作(标记已读、导入、清空、刷新), 由外壳处理。 */
  onFolderAction: (accountId: string, action: "markRead" | "import" | "export" | "empty" | "refresh", mailbox: Mailbox) => void;
  /** 「全部账号」里一类文件夹 (如各账号的收件箱) 一起导出成一个 .zip, 每个账号一个子文件夹; label 是这类文件夹的显示名。 */
  onExportUnified?: (boxes: { accountId: string; mailbox: Mailbox; accountLabel: string }[], label: string) => void;
  /** 首次同步还没把文件夹取回来: 一个文件夹都没有时显示占位而不是空白。 */
  syncing?: boolean;
  /** 邮件从列表拖到 accountId 账号的 mailboxId 文件夹上放下。 */
  /** single: 拖的是展开会话里的一封 (见 MailboxTree)。 */
  onDropEmails?: (keys: string[], accountId: string, mailboxId: string, single: boolean) => void;
  /** 账号名与颜色 (设置 → 账户), 外壳读一次传进来。 */
  looks: AccountLooks;
  /** 「收藏」里的文件夹 (右键文件夹收藏), 按收藏的先后。 */
  favorites: FavoriteFolder[];
  /** 筛选文件夹, 按新建的先后; 列在「全部账号」的「未读」下面。 */
  smartFolders: SmartFolder[];
}

const COLLAPSE_KEY = "czlmail.sidebar.collapsed";

/** 统一视图里的「未读」。 */
export const UNIFIED_UNREAD = "unread";

/**
 * 全部账号的文件夹平铺在一个侧栏里：个人账号在「文件夹」下，共享账号逐个列在「共享」下。
 *
 * 不做账号切换器：共享邮箱是日常要处理的收件箱，藏在下拉菜单后面意味着
 * 用户看不到那边有没有未读，只能挨个切过去看。
 */
export function MailSidebar({
  accounts,
  mailboxesByAccount,
  accountId,
  mailboxId,
  onSelect,
  unified,
  onSelectUnified,
  onMailboxesChanged,
  onFolderAction,
  onExportUnified,
  syncing,
  onDropEmails,
  looks,
  favorites,
  smartFolders,
}: Props) {
  useI18n();
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [folderAction, setFolderAction] = useState<FolderAction | null>(null);
  const [smartEdit, setSmartEdit] = useState<SmartFolder | null>(null);
  // 「未读」包含哪些文件夹 (右键「未读」可改), 与后端 unifiedMailboxes 一致。
  const unreadFolders = useUnreadFolders();
  const [unreadEdit, setUnreadEdit] = useState(false);
  // 筛选文件夹的邮件数: 文件夹的未读数变了 (同步到了新邮件、标了已读) 就重数。
  const smartCounts = useSmartFolderCounts(smartFolders, mailboxesByAccount);
  // 从「收藏」或「全部账号」按账号展开的行打开的文件夹 (key = 账号/文件夹, from = 哪一节的行,
  // sections = 那一行要展开着才看得到的节): 只高亮那一行, 别处的同一个文件夹不再同时高亮。
  const [via, setVia] = useState<{ key: string; from: string; sections: string[] } | null>(null);

  const act = (accId: string) => (action: FolderMenuAction, mailbox: Mailbox, label: string) => {
    switch (action) {
      case "create":
        return setFolderAction({ kind: "create", accountId: accId, parent: mailbox });
      case "rename":
      case "move":
      case "delete":
        return setFolderAction({ kind: action, accountId: accId, mailbox });
      case "pull":
        return pull(accId, mailbox.id, label);
      case "favorite":
        return api
          .setFavoriteFolder(accId, mailbox.id, !favoriteSet(accId).has(mailbox.id))
          .catch((err) => toast.error(errorMessage(err)));
      default:
        return onFolderAction(accId, action, mailbox);
    }
  };

  // 关了新邮件通知的账号(多为共享邮箱): 未读不算进汇总的红色角标, 自己的收件箱改灰底。
  // 与托盘角标(rust-core/src/tray_badge.rs 跳过静音账号)一致。
  const [muted, setMuted] = useState<Set<string>>(new Set());
  // 不并入「全部账号」的账号(设置 → 账户): 统一视图的条目与未读数都不算它, 与后端 unifiedMailboxes 一致。
  const [excluded, setExcluded] = useState<Set<string>>(new Set());
  useEffect(() => {
    const load = () =>
      api
        .getSettings()
        .then((s) => {
          setMuted(new Set(s.mutedMailAccounts ?? []));
          setExcluded(new Set(s.unifiedExcludedAccounts ?? []));
        })
        .catch(() => {});
    load();
    return onEvent(Events.settingsChanged, load);
  }, []);

  useEffect(() => {
    try {
      setCollapsed(JSON.parse(localStorage.getItem(COLLAPSE_KEY) ?? "{}"));
    } catch {
      // 偏好读不出来就全部展开。
    }
  }, []);

  // 有统一视图时它是日常入口, 「文件夹」「共享」默认收起; 用户展开、收起过的按记下的来。
  const hasUnified = accounts.length > 1;
  const defaultCollapsed = (key: string) =>
    // 统一视图里各类别按账号展开的子行 (同 Thunderbird) 默认收起, 外观与原来一样。
    key.startsWith("unified:") ||
    (hasUnified && (key === "personal" || key === "shared" || key.startsWith("signin:")));
  const isCollapsed = (key: string) => collapsed[key] ?? defaultCollapsed(key);

  function toggle(key: string, open?: boolean) {
    setCollapsed((prev) => {
      const next = { ...prev, [key]: open === undefined ? !(prev[key] ?? defaultCollapsed(key)) : !open };
      try {
        localStorage.setItem(COLLAPSE_KEY, JSON.stringify(next));
      } catch {
        // 存不下只影响下次启动。
      }
      return next;
    });
  }

  // 拖着邮件在收起的分组标题上停一会儿就展开, 好把邮件放进里面的文件夹(同 Outlook)。
  const [dragHover, setDragHover] = useState("");
  useEffect(() => onEmailDrag((items) => !items && setDragHover("")), []);
  useEffect(() => {
    if (!dragHover) return;
    const id = setTimeout(() => {
      setDragHover("");
      toggle(dragHover, true);
    }, 600);
    return () => clearTimeout(id);
    // toggle 每次渲染都是新函数, 计时只跟着悬停的分组走。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dragHover]);
  const dragExpand = (key: string) =>
    onDropEmails && isCollapsed(key)
      ? {
          onDragEnter: (e: React.DragEvent) => {
            if (draggedEmails(e)) setDragHover(key);
          },
          onDragLeave: (e: React.DragEvent) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragHover((cur) => (cur === key ? "" : cur));
          },
        }
      : {};

  // 整夹拉取在后台进行，进度用一条随进度更新的 toast 显示，id 按文件夹区分。
  useEffect(() => {
    return onEvent(Events.pullProgress, (s: PullStatus) => {
      const id = `pull:${s.accountId}/${s.mailboxId}`;
      if (!s.done) {
        const total = s.total > 0 ? ` / ${s.total}` : "";
        toast.loading(t("正在拉取：已检查 {0}{1} 封，新增 {2} 封", s.scanned, total, s.fetched), { id });
      } else if (s.error) {
        toast.error(t("拉取中断：{0}（已拉取的部分保留，可重试）", s.error), { id });
      } else {
        toast.success(t("拉取完成：共 {0} 封，新增 {1} 封", s.scanned, s.fetched), { id });
      }
    });
  }, []);

  async function pull(accId: string, boxId: string, label: string) {
    try {
      await api.pullMailbox(accId, boxId);
      toast.loading(t("开始拉取「{0}」", label), { id: `pull:${accId}/${boxId}` });
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  // 「文件夹」「共享」放主登录的账号; 其余登录 (#15) 各占一节, 标题是它的个人账号, 里面是它的文件夹与共享邮箱。
  const primary = accounts.filter((a) => !a.signIn);
  const personal = primary.filter((a) => a.isPersonal);
  const shared = primary.filter((a) => !a.isPersonal);
  const otherSignIns = [...new Set(accounts.filter((a) => a.signIn).map((a) => a.signIn))].map((id) => {
    const list = accounts.filter((a) => a.signIn === id);
    const own = list.filter((a) => a.isPersonal);
    // 一个登录下有多个邮箱或是网关邮箱 (czlmail 网关) 时, 每个邮箱各有一行标题, 这一节的标题用登录的服务器,
    // 不用第一个邮箱的名字, 否则看起来整节只属于那一个邮箱。
    const grouped = own.length > 1 || own.some((a) => a.upstream);
    const host = list[0].signInHost;
    return {
      id,
      list,
      own,
      shared: list.filter((a) => !a.isPersonal),
      // 用户在设置里给这个登录起了名字就用它 (服务器地址如 http://localhost:18090 说明不了是哪个邮箱)。
      title: looks[signInLookKey(id)]?.name || (grouped && host ? host : accountName(own[0] ?? list[0], looks)),
    };
  });
  const sumInbox = (list: Account[]) =>
    list.reduce((n, a) => n + (muted.has(a.id) ? 0 : inboxUnread(mailboxesByAccount[a.id])), 0);
  // 统一视图里在看的不是某个账号的文件夹, 账号文件夹都不高亮。
  const viaActive =
    !unified &&
    !!via &&
    via.key === `${accountId}/${mailboxId}` &&
    via.sections.every((sec) => !isCollapsed(sec));
  const selectedIn = (acc: string) => (!unified && !viaActive && acc === accountId ? mailboxId : "");
  const pick = (acc: string, box: string) => {
    setVia(null);
    onSelect(acc, box);
  };

  // 收藏: 文件夹已被删掉、账号已不在的条目不列。
  const favoriteSet = (acc: string) => new Set(favorites.filter((f) => f.accountId === acc).map((f) => f.mailboxId));
  const favoriteRows = favorites.flatMap((f) => {
    const account = accounts.find((a) => a.id === f.accountId);
    const box = mailboxesByAccount[f.accountId]?.find((m) => m.id === f.mailboxId);
    return account && box ? [{ account, box }] : [];
  });

  // 统一视图的条目: 至少一个账号有的系统文件夹, 按侧栏固定顺序, 「未读」跟在收件箱后面。
  // 条目按并入统一视图的账号列, 未读数只数其中没静音的账号。
  const allBoxes = accounts.flatMap((a) => mailboxesByAccount[a.id] ?? []);
  const unifiedAccounts = accounts.filter((a) => !excluded.has(a.id));
  const unifiedBoxes = unifiedAccounts.flatMap((a) => mailboxesByAccount[a.id] ?? []);
  const countedBoxes = unifiedAccounts.flatMap((a) => (muted.has(a.id) ? [] : (mailboxesByAccount[a.id] ?? [])));
  // 草稿是总数而不是未读数 (同账号文件夹), 也不是通知, 静音的账号照样算。
  const unreadOf = (kind: string) =>
    kind === "drafts"
      ? unifiedBoxes.filter((m) => m.kind === kind).reduce((n, m) => n + m.totalEmails, 0)
      : countedBoxes.filter((m) => m.kind === kind).reduce((n, m) => n + m.unreadEmails, 0);
  const unifiedRows: {
    view: string;
    icon: typeof MailWarning;
    color?: string;
    label: string;
    unread: number;
    badge: boolean;
    perAccount?: { account: Account; box: Mailbox }[];
    /** 「未读」与筛选文件夹按账号展开的行: 点了打开只含这个账号的同一视图。 */
    accountRows?: { account: Account; count: number }[];
    smart?: SmartFolder;
  }[] = KIND_ORDER.filter((kind) => unifiedBoxes.some((m) => m.kind === kind)).map((kind) => ({
    view: kind,
    // 展开后每个账号的同类文件夹一行, 点了直接进那个账号的文件夹。
    perAccount: unifiedAccounts.flatMap((account) =>
      (mailboxesByAccount[account.id] ?? []).filter((m) => m.kind === kind).map((box) => ({ account, box })),
    ),
    icon: mailboxIcon(kind),
    color: mailboxColor(kind),
    label: mailboxLabel({ kind, name: kind }),
    unread: unreadOf(kind),
    badge: kind === "inbox",
  }));
  const accountUnread = (acc: string) =>
    (mailboxesByAccount[acc] ?? []).filter((m) => inUnread(unreadFolders, acc, m)).reduce((n, m) => n + m.unreadEmails, 0);
  // 筛选文件夹: 条件里有「未读」时数未读 (红色角标, 同「未读」), 否则数全部 (灰字, 同草稿)。
  const smartRows = smartFolders.map((f) => {
    const count = smartCounts[f.id];
    const num = (c?: { total: number; unread: number }) => (c ? (f.unread ? c.unread : c.total) : 0);
    // 红色角标 (条件里有「未读」) 与「未读」一样不算静音的账号; 灰字的总数照样算。
    const rowCount = f.unread
      ? Object.entries(count?.accounts ?? {}).reduce((n, [acc, c]) => (muted.has(acc) ? n : n + c.unread), 0)
      : num(count);
    // 选了账号的只列那几个, 否则同「全部账号」。
    const scoped = f.accounts?.length || f.accountsElsewhere ? accounts.filter((a) => f.accounts?.includes(a.id)) : unifiedAccounts;
    return {
      view: smartView(f.id),
      icon: FolderSearch,
      color: "text-folder-inbox",
      label: f.name,
      unread: rowCount,
      badge: f.unread,
      accountRows: scoped.map((account) => ({ account, count: num(count?.accounts?.[account.id]) })),
      smart: f,
    };
  });
  if (unifiedRows.length > 0) {
    unifiedRows.splice(
      unifiedRows[0].view === "inbox" ? 1 : 0,
      0,
      {
        view: UNIFIED_UNREAD,
        icon: MailWarning,
        color: "text-folder-inbox",
        label: t("未读"),
        unread: unifiedAccounts.filter((a) => !muted.has(a.id)).reduce((n, a) => n + accountUnread(a.id), 0),
        badge: true,
        accountRows: unifiedAccounts
          .filter((a) => (mailboxesByAccount[a.id] ?? []).length > 0)
          .map((account) => ({ account, count: accountUnread(account.id) })),
      },
      ...smartRows,
    );
  }

  async function deleteSmart(f: SmartFolder) {
    if (!window.confirm(t("删除筛选文件夹「{0}」？其中的邮件不受影响。", f.name))) return;
    try {
      await api.deleteSmartFolder(f.id);
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  /** 「未读」与它按账号展开的行的右键菜单: 选包含哪些文件夹。 */
  const unreadMenu = (row: React.ReactNode) => (
    <ContextMenu>
      <ContextMenuTrigger asChild>{row}</ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuItem onSelect={() => setUnreadEdit(true)}>
          <ListChecks className="size-4" />
          {t("选择文件夹…")}
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );

  /**
   * 「全部账号」里一类文件夹那一行 (收件箱、已发送…) 的右键菜单: 作用于各账号的同类文件夹。
   * 没有它时这一行右键会弹出 WebView 自带的菜单。
   */
  const kindMenu = (label: string, boxes: { account: Account; box: Mailbox }[], row: React.ReactNode) => (
    <ContextMenu>
      <ContextMenuTrigger asChild>{row}</ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuLabel className="truncate" title={label}>
          {label}
        </ContextMenuLabel>
        <ContextMenuItem
          onSelect={() => {
            for (const { account, box } of boxes) if (box.unreadEmails > 0) onFolderAction(account.id, "markRead", box);
          }}
          disabled={!boxes.some(({ box }) => box.unreadEmails > 0)}
        >
          <MailOpen className="size-4" />
          {t("将文件夹标记为已读")}
        </ContextMenuItem>
        {onExportUnified && (
          <ContextMenuItem
            onSelect={() =>
              onExportUnified(
                boxes.map(({ account, box }) => ({ accountId: account.id, mailbox: box, accountLabel: accountName(account, looks) })),
                label,
              )
            }
            disabled={!boxes.some(({ box }) => box.totalEmails > 0)}
          >
            <Download className="size-4" />
            {t("将文件夹导出为 .zip…")}
          </ContextMenuItem>
        )}
      </ContextMenuContent>
    </ContextMenu>
  );

  /** 筛选文件夹那一行的右键菜单。 */
  const smartMenu = (f: SmartFolder, row: React.ReactNode) => (
    <ContextMenu>
      <ContextMenuTrigger asChild>{row}</ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuLabel className="truncate" title={f.name}>
          {f.name}
        </ContextMenuLabel>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => setSmartEdit(f)}>
          <Pencil className="size-4" />
          {t("编辑筛选文件夹…")}
        </ContextMenuItem>
        <ContextMenuItem variant="destructive" onSelect={() => void deleteSmart(f)}>
          <Trash2 className="size-4" />
          {t("删除筛选文件夹")}
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );

  // 共享邮箱, 以及同一登录下的多个个人账号 (czlmail 网关每个上游邮箱一个): 每个账号一行可折叠的标题。
  // 网关账号的标题带上游类型图标与状态 (需要重新授权 / 连不上 / 同步中), 能重新授权时旁边给网关后台入口。
  // own: 登录自己的个人邮箱, 每行带「新建文件夹」; 一个登录下有多个邮箱时节标题上的「+」分不清建到哪个邮箱, 放到这里。
  const renderAccounts = (list: Account[], own = false) =>
    list.map((acc) => {
      const key = `acc:${acc.id}`;
      const open = !isCollapsed(key);
      const KindIcon = upstreamKind(acc.upstream)?.icon ?? UserRound;
      const reauth = acc.upstream?.reauthUrl;
      return (
        <div key={acc.id} className="flex flex-col">
          <div className="group/acc flex items-center">
            <button
              type="button"
              onClick={() => toggle(key)}
              {...dragExpand(key)}
              aria-expanded={open}
              className={`${MAIL_SIDEBAR_ROW_HEIGHT} text-muted-foreground hover:bg-muted hover:text-foreground flex min-w-0 flex-1 items-center gap-1.5 rounded-sm px-2 text-left text-sm`}
            >
              <ChevronDown
                className={cn("size-3.5 shrink-0 transition-transform", !open && "-rotate-90")}
              />
              <KindIcon className="size-4 shrink-0" />
              <AccountDot color={accountColor(acc.id, looks)} />
              <span className="min-w-0 flex-1 truncate" title={acc.name}>
                {accountName(acc, looks)}
              </span>
              <UpstreamBadge info={acc.upstream} />
              {/* 展开时收件箱行自己有角标, 折叠时才在账号名上显示, 否则看不出是哪个共享邮箱来了信。 */}
              {!open && <UnreadBadge count={inboxUnread(mailboxesByAccount[acc.id])} quiet={muted.has(acc.id)} />}
            </button>
            {reauth && (
              <button
                type="button"
                onClick={() => openExternal(reauth)}
                title={t("打开网关后台")}
                aria-label={t("打开网关后台")}
                className="text-muted-foreground hover:text-foreground shrink-0 rounded-sm p-1"
              >
                <ExternalLink className="size-3.5" />
              </button>
            )}
            {own && (
              <button data-touch-target
                type="button"
                onClick={() => setFolderAction({ kind: "create", accountId: acc.id })}
                aria-label={t("在 {0} 中新建文件夹", accountName(acc, looks))}
                title={t("在 {0} 中新建文件夹", accountName(acc, looks))}
                className="text-muted-foreground hover:bg-muted hover:text-foreground rounded-sm p-1 opacity-0 group-hover/acc:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100"
              >
                <Plus className="size-3.5" />
              </button>
            )}
          </div>
          {open && (
            <MailboxTree
              mailboxes={mailboxesByAccount[acc.id] ?? []}
              selectedId={selectedIn(acc.id)}
              onSelect={(id) => pick(acc.id, id)}
              onAction={act(acc.id)}
              favorites={favoriteSet(acc.id)}
              indent={1}
              quiet={muted.has(acc.id)}
              accountId={acc.id}
              onDropEmails={onDropEmails && ((keys, box, single) => onDropEmails(keys, acc.id, box, single))}
            />
          )}
        </div>
      );
    });

  // 登录自己的个人账号: 只有一个普通账号时直接列文件夹 (与原来相同);
  // 有多个 (czlmail 网关) 或是网关账号时按账号分组, 否则几个收件箱连在一起分不清, 上游状态也没处显示。
  const ownGrouped = (list: Account[]) => !(list.length === 1 && !list[0].upstream);
  const renderOwn = (list: Account[]) =>
    !ownGrouped(list)
      ? list.map((acc) => (
          <MailboxTree
            key={acc.id}
            mailboxes={mailboxesByAccount[acc.id] ?? []}
            selectedId={selectedIn(acc.id)}
            onSelect={(id) => pick(acc.id, id)}
            onAction={act(acc.id)}
            favorites={favoriteSet(acc.id)}
            quiet={muted.has(acc.id)}
            accountId={acc.id}
            onDropEmails={onDropEmails && ((keys, box, single) => onDropEmails(keys, acc.id, box, single))}
          />
        ))
      : renderAccounts(list, true);

  // 主登录占「文件夹」「共享」两节, 其余登录各一节; 先后照账号列表 (设置 → 账户里可以拖动调整, 主登录也能往后放)。
  const signInOrder = [...new Set(accounts.map((a) => a.signIn))];
  const primarySections = (
    <>
      {personal.length > 0 && (
        <Section
          // 主登录只有一个个人邮箱且用户给它起了名字 (设置 → 账户): 节标题用这个名字, 否则照旧「文件夹」。
          title={(personal.length === 1 && looks[personal[0].id]?.name) || tContext("heading", "文件夹")}
          color={personal.length === 1 ? accountColor(personal[0].id, looks) : undefined}
          open={!isCollapsed("personal")}
          onToggle={() => toggle("personal")}
          unread={sumInbox(personal)}
          onAdd={ownGrouped(personal) ? undefined : () => setFolderAction({ kind: "create", accountId: personal[0].id })}
          headerProps={dragExpand("personal")}
        >
          {renderOwn(personal)}
        </Section>
      )}

      {shared.length > 0 && (
        <Section
          title={t("共享")}
          open={!isCollapsed("shared")}
          onToggle={() => toggle("shared")}
          unread={sumInbox(shared)}
          headerProps={dragExpand("shared")}
        >
          {renderAccounts(shared)}
        </Section>
      )}
    </>
  );
  const renderSignIn = (id: string) => {
    const g = otherSignIns.find((x) => x.id === id);
    if (!g) return null;
    const key = `signin:${g.id}`;
    return (
      <Section
        key={key}
        title={g.title}
        color={g.own.length === 1 && !g.own[0].upstream ? accountColor(g.own[0].id, looks) : undefined}
        open={!isCollapsed(key)}
        onToggle={() => toggle(key)}
        unread={sumInbox(g.list)}
        onAdd={g.own.length > 0 && !ownGrouped(g.own) ? () => setFolderAction({ kind: "create", accountId: g.own[0].id }) : undefined}
        headerProps={dragExpand(key)}
      >
        {renderOwn(g.own)}
        {renderAccounts(g.shared)}
      </Section>
    );
  };

  if (syncing && allBoxes.length === 0) return <SidebarSkeleton />;

  return (
    <div className="flex flex-col gap-3">
      {/* 只有一个账号时统一视图与「文件夹」完全重复, 不显示。 */}
      {hasUnified && unifiedRows.length > 0 && (
        <Section
          title={t("全部账号")}
          open={!isCollapsed("unified")}
          onToggle={() => toggle("unified")}
          unread={sumInbox(accounts)}
          onAdd={() => setSmartEdit(emptySmartFolder())}
          addLabel={t("新建筛选文件夹")}
        >
          <nav className="flex flex-col gap-0.5" aria-label={t("全部账号")}>
            {unifiedRows.map((row) => {
              const key = `unified:${row.view}`;
              const expandable = (row.perAccount?.length ?? 0) > 1 || (row.accountRows?.length ?? 0) > 1;
              const open = expandable && !isCollapsed(key);
              return (
                <div key={row.view} className="flex flex-col gap-0.5">
                  <div className="flex items-center">
                    {expandable ? (
                      <button
                        type="button"
                        onClick={() => toggle(key)}
                        aria-expanded={open}
                        aria-label={open ? t("收起各账号") : t("按账号展开")}
                        title={open ? t("收起各账号") : t("按账号展开")}
                        className={`${MAIL_SIDEBAR_ROW_HEIGHT} text-muted-foreground hover:text-foreground flex w-4 shrink-0 items-center justify-center rounded-sm max-md:w-9`}
                      >
                        <ChevronDown className={cn("size-3 transition-transform", !open && "-rotate-90")} />
                      </button>
                    ) : (
                      <span aria-hidden className="w-4 shrink-0 max-md:w-9" />
                    )}
                    {(() => {
                      const button = (
                        <FolderButton
                          icon={row.icon}
                          color={row.color}
                          label={row.label}
                          selected={unified === row.view}
                          onClick={() => onSelectUnified(row.view)}
                          unread={row.unread}
                          badge={row.badge}
                        />
                      );
                      if (row.smart) return smartMenu(row.smart, button);
                      if (row.view === UNIFIED_UNREAD) return unreadMenu(button);
                      return row.perAccount?.length ? kindMenu(row.label, row.perAccount, button) : button;
                    })()}
                  </div>
                  {open &&
                    row.accountRows?.map(({ account, count }) => {
                      const view = viewForAccount(row.view, account.id);
                      const button = (
                      <FolderButton
                        icon={row.icon}
                        depth={1}
                        leading={<AccountDot color={accountColor(account.id, looks)} slot />}
                        label={accountName(account, looks)}
                        title={`${row.label} · ${account.name}`}
                        selected={unified === view}
                        onClick={() => onSelectUnified(view)}
                        unread={count}
                        badge={row.badge}
                        quiet={muted.has(account.id)}
                      />
                      );
                      return (
                        <div key={view} className="flex items-center">
                          <span aria-hidden className="w-4 shrink-0 max-md:w-9" />
                          {row.view === UNIFIED_UNREAD ? unreadMenu(button) : button}
                        </div>
                      );
                    })}
                  {open &&
                    row.perAccount?.map(({ account, box }) => {
                      const key = `${account.id}/${box.id}`;
                      return (
                        <div key={key} className="flex items-center">
                          <span aria-hidden className="w-4 shrink-0 max-md:w-9" />
                          <MailboxRow
                            node={box}
                            indent={1}
                            display={{
                              label: accountName(account, looks),
                              title: `${mailboxLabel(box)} · ${account.name}`,
                              leading: <AccountDot color={accountColor(account.id, looks)} slot />,
                            }}
                            selected={viaActive && via?.from === `unified:${row.view}` && via.key === key}
                            onSelect={(id) => {
                              setVia({
                                key: `${account.id}/${id}`,
                                from: `unified:${row.view}`,
                                sections: ["unified", `unified:${row.view}`],
                              });
                              onSelect(account.id, id);
                            }}
                            favorite={favoriteSet(account.id).has(box.id)}
                            onAction={act(account.id)}
                            quiet={muted.has(account.id)}
                            drop={
                              onDropEmails && {
                                accountId: account.id,
                                onDropEmails: (keys, boxId, single) => onDropEmails(keys, account.id, boxId, single),
                              }
                            }
                          />
                        </div>
                      );
                    })}
                </div>
              );
            })}
          </nav>
        </Section>
      )}

      {/* 只有一个账号时没有「全部账号」, 筛选文件夹单独一节; 还没有筛选文件夹时也留着标题, 「+」在这里新建。 */}
      {!hasUnified && accounts.length > 0 && (
        <Section
          title={t("筛选文件夹")}
          open={!isCollapsed("smart")}
          onToggle={() => toggle("smart")}
          onAdd={() => setSmartEdit(emptySmartFolder())}
          addLabel={t("新建筛选文件夹")}
        >
          <nav className="flex flex-col gap-0.5" aria-label={t("筛选文件夹")}>
            {smartRows.map((row) => (
              <div key={row.view}>
                {smartMenu(
                  row.smart,
                  <FolderButton
                    icon={row.icon}
                    color={row.color}
                    label={row.label}
                    selected={unified === row.view}
                    onClick={() => onSelectUnified(row.view)}
                    unread={row.unread}
                    badge={row.badge}
                  />,
                )}
              </div>
            ))}
          </nav>
        </Section>
      )}

      {favoriteRows.length > 0 && (
        <Section title={t("收藏")} open={!isCollapsed("favorites")} onToggle={() => toggle("favorites")}>
          <nav className="flex flex-col gap-0.5" aria-label={t("收藏")}>
            {favoriteRows.map(({ account, box }) => {
              const key = `${account.id}/${box.id}`;
              return (
                <MailboxRow
                  key={key}
                  node={box}
                  indent={0}
                  // 多个账号时在名字后注明是哪个邮箱 (用户起的名字优先); 一个账号时不注。
                  display={{
                    label: mailboxLabel(box),
                    title: `${box.name} · ${account.name}`,
                    hint: accounts.length > 1 ? accountName(account, looks) : undefined,
                  }}
                  selected={viaActive && via?.from === "favorites" && via.key === key}
                  onSelect={(id) => {
                    setVia({ key: `${account.id}/${id}`, from: "favorites", sections: ["favorites"] });
                    onSelect(account.id, id);
                  }}
                  onAction={act(account.id)}
                  favorite
                  quiet={muted.has(account.id)}
                  drop={
                    onDropEmails && {
                      accountId: account.id,
                      onDropEmails: (keys, boxId, single) => onDropEmails(keys, account.id, boxId, single),
                    }
                  }
                />
              );
            })}
          </nav>
        </Section>
      )}

      {signInOrder.map((id) => (id ? renderSignIn(id) : <Fragment key="primary">{primarySections}</Fragment>))}

      <FolderDialog
        action={folderAction}
        mailboxes={folderAction ? (mailboxesByAccount[folderAction.accountId] ?? []) : []}
        onClose={() => setFolderAction(null)}
        onDone={onMailboxesChanged}
      />
      <SmartFolderDialog
        folder={smartEdit}
        accounts={accounts}
        onClose={() => setSmartEdit(null)}
        // 新建的筛选文件夹直接打开。
        onSaved={(f) => !smartEdit?.id && onSelectUnified(smartView(f.id))}
      />
      <UnreadFoldersDialog
        open={unreadEdit}
        accounts={unifiedAccounts}
        mailboxesByAccount={mailboxesByAccount}
        value={unreadFolders}
        onClose={() => setUnreadEdit(false)}
      />
    </div>
  );
}

/**
 * 账号颜色的小圆点 (设置 → 账户)。没设颜色时不占位;
 * slot 时占图标的位置, 没设颜色画一个空心小圈 (与「灰色」分开), 一列行的名字对齐。
 */
function AccountDot({ color, slot }: { color?: string; slot?: boolean }) {
  if (!slot) {
    return color ? <span aria-hidden className="size-1.5 shrink-0 rounded-full" style={{ backgroundColor: color }} /> : null;
  }
  return (
    <span aria-hidden className="flex size-4 shrink-0 items-center justify-center">
      <span
        className={cn("size-1.5 rounded-full", !color && "border-muted-foreground/50 border")}
        style={color ? { backgroundColor: color } : undefined}
      />
    </span>
  );
}

function Section({
  title,
  color,
  open,
  onToggle,
  onAdd,
  addLabel,
  unread = 0,
  headerProps,
  children,
}: {
  title: string;
  /** 这一节只有一个账号时它的颜色 (设置 → 账户), 标题前一个小圆点。 */
  color?: string;
  open: boolean;
  onToggle: () => void;
  onAdd?: () => void;
  /** 「+」按钮的说明, 默认「新建文件夹」。 */
  addLabel?: string;
  /** 折叠时显示的收件箱未读数。 */
  unread?: number;
  /** 标题按钮上的额外属性 (拖动邮件时悬停展开)。 */
  headerProps?: React.ComponentProps<"button">;
  children: React.ReactNode;
}) {
  useI18n();
  return (
    <section className="flex flex-col gap-0.5">
      <div className="group/section flex items-center">
        <button
          type="button"
          {...headerProps}
          onClick={onToggle}
          aria-expanded={open}
          className={`${MAIL_SIDEBAR_ROW_HEIGHT} hover:bg-muted flex min-w-0 flex-1 items-center gap-1.5 rounded-sm px-2 text-left text-sm font-semibold`}
        >
          <ChevronDown className={cn("size-3.5 shrink-0 transition-transform", !open && "-rotate-90")} />
          <AccountDot color={color} />
          <span className="min-w-0 flex-1 truncate">{title}</span>
          {!open && <UnreadBadge count={unread} />}
        </button>
        {onAdd && (
          <button data-touch-target
            type="button"
            onClick={onAdd}
            aria-label={addLabel ?? t("新建文件夹")}
            title={addLabel ?? t("新建文件夹")}
            className="text-muted-foreground hover:bg-muted hover:text-foreground rounded-sm p-1 opacity-0 group-hover/section:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100"
          >
            <Plus className="size-3.5" />
          </button>
        )}
      </div>
      {open && <div className="flex flex-col gap-1">{children}</div>}
    </section>
  );
}
