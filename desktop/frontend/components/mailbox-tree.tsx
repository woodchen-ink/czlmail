"use client";

import { dateLocale, t, tContext } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useMemo, useState } from "react";
import {
  Archive,
  CloudDownload,
  Download,
  CalendarClock,
  FileText,
  Folder,
  FolderInput,
  FolderPlus,
  FolderX,
  Inbox,
  MailOpen,
  Star,
  StarOff,
  Pencil,
  RefreshCw,
  Send,
  ShieldAlert,
  Trash2,
  Upload,
} from "lucide-react";

import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuLabel,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { UnreadBadge } from "@/components/unread-badge";
import { cn } from "@/lib/utils";
import { SELECTED_NAV } from "@/lib/selection";
import { MAIL_SIDEBAR_ROW_HEIGHT } from "@/lib/mail-toolbar-layout";
import type { Mailbox } from "@/lib/api";
import { canDropEmails, draggedEmails, endEmailDrag, keysToMove, onEmailDrag } from "@/lib/email-drag";

/** 文件夹右键菜单的操作。 */
export type FolderMenuAction =
  | "markRead"
  | "create"
  | "rename"
  | "move"
  | "import"
  | "export"
  | "pull"
  | "empty"
  | "delete"
  | "refresh"
  | "favorite";

interface Props {
  mailboxes: Mailbox[];
  selectedId: string;
  onSelect: (id: string) => void;
  /** 右键菜单操作。label 是界面上显示的文件夹名。未提供时没有右键菜单。 */
  onAction?: (action: FolderMenuAction, mailbox: Mailbox, label: string) => void;
  /** 整棵树的额外缩进，供共享账号的文件夹挂在账号名下方。 */
  indent?: number;
  /** 账号关了新邮件通知: 收件箱未读用灰底角标。 */
  quiet?: boolean;
  /** 这棵树所属的账号与邮件拖到文件夹上放下时的回调; 不给时文件夹不接收拖放。 */
  accountId?: string;
  /** single: 拖的是展开会话里的一封, 只移它; 否则拖的是会话行, 调用方移动整个会话。 */
  onDropEmails?: (keys: string[], mailboxId: string, single: boolean) => void;
  /** 这个账号里收藏的文件夹 id (侧栏「收藏」), 右键菜单据此显示「收藏」或「取消收藏」。 */
  favorites?: Set<string>;
}

/**
 * 按类别（kind）而非名称决定图标、中文名与排序。kind 由后端给出：
 * 服务器有 role 就用 role，没有则按常见名称识别；识别不出的是自建文件夹，保留原名。
 */
// 颜色类名必须是完整字面量，Tailwind 按源码文本扫描生成样式，拼接出来的类名不会生效。
const getKindMeta: () => (Record<string, { icon: typeof Inbox; label: string; color: string }>) = () => ({
  inbox: { icon: Inbox, label: t("收件箱"), color: "text-folder-inbox" },
  drafts: { icon: FileText, label: t("草稿"), color: "text-folder-drafts" },
  scheduled: { icon: CalendarClock, label: t("已计划"), color: "text-folder-scheduled" },
  sent: { icon: Send, label: tContext("folder", "已发送"), color: "text-folder-sent" },
  archive: { icon: Archive, label: tContext("folder", "归档"), color: "text-folder-archive" },
  junk: { icon: ShieldAlert, label: t("垃圾邮件"), color: "text-folder-junk" },
  trash: { icon: Trash2, label: tContext("folder", "已删除"), color: "text-folder-trash" },
});

/** 常用邮箱的固定顺序。服务端的 sortOrder 多数为 0，排不出有意义的次序。 */
/** 界面上显示的文件夹名: 系统文件夹用中文名, 自建文件夹保留原名。 */
export function mailboxLabel(m: Pick<Mailbox, "kind" | "name">): string {
  return getKindMeta()[m.kind]?.label ?? m.name;
}

/** 文件夹类别对应的图标, 自建文件夹为普通文件夹图标。 */
/** 账号收件箱的未读数, 供折叠起来的账号与分组显示。 */
export function inboxUnread(mailboxes: Mailbox[] | undefined): number {
  return mailboxes?.find((m) => m.kind === "inbox")?.unreadEmails ?? 0;
}

export function mailboxIcon(kind: string): typeof Inbox {
  return getKindMeta()[kind]?.icon ?? Folder;
}

export const KIND_ORDER = ["inbox", "drafts", "scheduled", "sent", "archive", "junk", "trash"];

interface Node extends Mailbox {
  children: Node[];
  depth: number;
}

/** 按侧栏的顺序与层级拍平文件夹, 供「移动到」之类的列表使用。 */
export function mailboxTreeOrder(mailboxes: Mailbox[]): (Mailbox & { depth: number })[] {
  return buildTree(mailboxes);
}

export function MailboxTree({ mailboxes, selectedId, onSelect, onAction, indent = 0, quiet, accountId, onDropEmails, favorites }: Props) {
  useI18n();
  const nodes = useMemo(() => buildTree(mailboxes), [mailboxes]);
  const drop = accountId && onDropEmails ? { accountId, onDropEmails } : undefined;

  return (
    <nav className="flex flex-col gap-0.5" aria-label={t("邮箱")}>
      {nodes.map((node) => (
        <MailboxRow
          key={node.id}
          node={node}
          selected={node.id === selectedId}
          onSelect={onSelect}
          onAction={onAction}
          indent={indent}
          quiet={quiet}
          drop={drop}
          favorite={favorites?.has(node.id)}
        />
      ))}
    </nav>
  );
}

/**
 * 一行文件夹, 带右键菜单与拖放。统一视图按账号展开的行也用它 (display 换成账号名与账号色圆点),
 * 与账号自己那一节里的同一个文件夹行为一致。
 */
export function MailboxRow({
  node,
  selected,
  onSelect,
  onAction,
  indent,
  quiet,
  drop,
  display,
  favorite,
}: {
  node: Mailbox & { depth?: number };
  selected: boolean;
  onSelect: (id: string) => void;
  onAction?: Props["onAction"];
  indent: number;
  quiet?: boolean;
  drop?: { accountId: string; onDropEmails: (keys: string[], mailboxId: string, single: boolean) => void };
  /** 换掉行里的文字与图标 (leading 不给时用文件夹图标), hint 是名字后的浅色小字; 右键菜单的标题仍是文件夹名。 */
  display?: { label: string; title: string; leading?: React.ReactNode; hint?: string };
  /** 已在侧栏「收藏」里。 */
  favorite?: boolean;
}) {
  useI18n();
  const meta = getKindMeta()[node.kind];
  const Icon = meta?.icon ?? Folder;
  const label = meta?.label ?? node.name;
  const [dropOver, setDropOver] = useState(false);
  // 拖动取消 (Esc、放到别处) 时不一定经过 dragleave, 拖动结束一律取消高亮。
  const droppable = !!drop;
  useEffect(() => (droppable ? onEmailDrag((items) => !items && setDropOver(false)) : undefined), [droppable]);

  // 只有能放下时才 preventDefault: 否则指针显示禁止符号, 文件夹也不高亮。
  const dropHandlers = drop
    ? {
        onDragOver: (e: React.DragEvent) => {
          const items = draggedEmails(e);
          if (!items || !canDropEmails(items, drop.accountId, node)) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "move";
          if (!dropOver) setDropOver(true);
        },
        onDragLeave: (e: React.DragEvent) => {
          if (!e.currentTarget.contains(e.relatedTarget as globalThis.Node | null)) setDropOver(false);
        },
        onDrop: (e: React.DragEvent) => {
          setDropOver(false);
          const items = draggedEmails(e);
          if (!items || !canDropEmails(items, drop.accountId, node)) return;
          e.preventDefault();
          // 移走的行随即从列表消失, 源元素不在了就收不到 dragend, 这里先结束拖动。
          endEmailDrag();
          drop.onDropEmails(keysToMove(items, node.id), node.id, items.every((i) => i.member));
        },
      }
    : {};

  const row = (
    <FolderButton
      icon={Icon}
      color={meta?.color}
      leading={display?.leading}
      hint={display?.hint}
      label={display?.label ?? label}
      title={display?.title ?? node.name}
      selected={selected}
      onClick={() => onSelect(node.id)}
      depth={(node.depth ?? 0) + indent}
      // 草稿箱显示草稿总数(同 Outlook): 草稿一般都是已读的, 未读数总是 0, 看不出还有几封没写完。
      unread={node.kind === "drafts" ? node.totalEmails : node.unreadEmails}
      // 收件箱用醒目的角标; 其它文件夹(垃圾邮件、归档等)的未读多是不必处理的, 保持灰字。
      badge={node.kind === "inbox"}
      quiet={quiet}
      dropTarget={dropOver}
      {...dropHandlers}
    />
  );

  if (!onAction) return row;
  // 有 role 的系统文件夹不能改名、移动、删除。
  const custom = !node.role;
  const rights = node.myRights ?? {};
  const act = (action: FolderMenuAction) => () => onAction(action, node, label);

  // 条目与顺序同 Bulwark, 另加本程序的「移动到」「从服务器拉取全部邮件」。
  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>{row}</ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuLabel className="truncate" title={node.name}>
          {label}
        </ContextMenuLabel>
        <ContextMenuItem onSelect={act("markRead")} disabled={node.unreadEmails === 0 || rights.maySetSeen === false}>
          <MailOpen />
          {t("将文件夹标记为已读")}</ContextMenuItem>
        <ContextMenuItem onSelect={act("favorite")}>
          {favorite ? <StarOff /> : <Star />}
          {favorite ? t("取消收藏") : t("收藏")}</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={act("create")} disabled={rights.mayCreateChild === false}>
          <FolderPlus />
          {t("新建子文件夹…")}</ContextMenuItem>
        <ContextMenuItem onSelect={act("rename")} disabled={!custom || rights.mayRename === false}>
          <Pencil />
          {t("重命名…")}</ContextMenuItem>
        <ContextMenuItem onSelect={act("move")} disabled={!custom || rights.mayRename === false}>
          <FolderInput />
          {t("移动到…")}</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={act("import")} disabled={rights.mayAddItems === false}>
          <Upload />
          {t("导入 .eml 或 .zip…")}</ContextMenuItem>
        <ContextMenuItem onSelect={act("export")} disabled={node.totalEmails === 0}>
          <Download />
          {t("将文件夹导出为 .zip…")}</ContextMenuItem>
        <ContextMenuItem onSelect={act("pull")}>
          <CloudDownload />
          {t("从服务器拉取全部邮件")}</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem
          variant="destructive"
          onSelect={act("empty")}
          disabled={node.totalEmails === 0 || rights.mayRemoveItems === false}
        >
          <FolderX />
          {t("清空文件夹")}</ContextMenuItem>
        <ContextMenuItem variant="destructive" onSelect={act("delete")} disabled={!custom || rights.mayDelete === false}>
          <Trash2 />
          {t("删除文件夹")}</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={act("refresh")}>
          <RefreshCw />
          {t("刷新")}</ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );
}

/** 侧栏里的一行文件夹, 账号文件夹与统一视图共用。 */
export function FolderButton({
  icon: Icon,
  color,
  label,
  title,
  selected,
  onClick,
  depth = 0,
  unread,
  badge,
  quiet,
  dropTarget,
  leading,
  hint,
  ...rest
}: {
  icon: typeof Inbox;
  /** 名字后面的浅色小字 (「收藏」里注明是哪个邮箱)。 */
  hint?: string;
  /** 换掉图标的元素 (统一视图按账号展开的行放账号色圆点)。 */
  leading?: React.ReactNode;
  /** 图标颜色类名(完整字面量), 不给时为灰色。 */
  color?: string;
  label: string;
  title?: string;
  selected: boolean;
  onClick: () => void;
  depth?: number;
  unread: number;
  /** 未读数用红色角标(需要处理的)还是灰字。 */
  badge: boolean;
  /** 角标用灰底(关了通知的账号)。 */
  quiet?: boolean;
  /** 拖着邮件停在这个文件夹上, 松开就移进来。 */
  dropTarget?: boolean;
} & Omit<React.ComponentProps<"button">, "onClick" | "title">) {
  return (
    <button
      type="button"
      {...rest}
      onClick={onClick}
      aria-current={selected ? "page" : undefined}
      className={cn(
        MAIL_SIDEBAR_ROW_HEIGHT,
        "group flex w-full min-w-0 items-center gap-2 rounded-sm px-2 text-left text-sm transition-colors",
        "hover:bg-muted focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
        selected && cn(SELECTED_NAV, "font-medium"),
        // 目标文件夹整行铺强调色, 图标也跟着反白, 一眼看出会落到哪里。
        dropTarget && "bg-accent text-accent-foreground hover:bg-accent font-medium shadow-md [&_svg]:text-accent-foreground",
      )}
      style={{ paddingLeft: `${depth * 12 + 8}px` }}
    >
      {leading ?? <Icon className={cn("size-4 shrink-0", color ?? "text-muted-foreground")} />}
      <span className="min-w-0 flex-1 truncate" title={title ?? label}>
        {label}
        {hint && <span className="text-muted-foreground ml-1.5 text-xs">{hint}</span>}
      </span>
      {badge ? (
        <UnreadBadge count={unread} quiet={quiet} />
      ) : unread > 0 && (
        <span className="text-muted-foreground shrink-0 text-xs tabular-nums">{unread}</span>
      )}
    </button>
  );
}

/** 文件夹类别的图标颜色类名, 自建文件夹没有。 */
export function mailboxColor(kind: string): string | undefined {
  return getKindMeta()[kind]?.color;
}

/**
 * 把平表建成树后再拍平成带缩进层级的列表。
 *
 * 渲染成扁平列表而不是嵌套 DOM，是为了让键盘上下键的移动顺序与视觉顺序一致 ——
 * 嵌套结构下 Tab 序会在展开折叠时跳变。
 */
function buildTree(mailboxes: Mailbox[]): Node[] {
  const byId = new Map<string, Node>();
  for (const m of mailboxes) {
    byId.set(m.id, { ...m, children: [], depth: 0 });
  }

  const roots: Node[] = [];
  for (const node of byId.values()) {
    // 父邮箱可能因为未订阅而不在列表里，此时把它当作顶层，
    // 否则整棵子树会连同其中的未读邮件一起从界面上消失。
    const parent = node.parentId ? byId.get(node.parentId) : undefined;
    if (parent) {
      parent.children.push(node);
    } else {
      roots.push(node);
    }
  }

  sortNodes(roots);

  const flat: Node[] = [];
  const walk = (list: Node[], depth: number) => {
    for (const node of list) {
      node.depth = depth;
      flat.push(node);
      sortNodes(node.children);
      walk(node.children, depth + 1);
    }
  };
  walk(roots, 0);

  return flat;
}

function sortNodes(list: Node[]) {
  list.sort((a, b) => {
    const ra = KIND_ORDER.indexOf(a.kind);
    const rb = KIND_ORDER.indexOf(b.kind);
    // 有角色的排在自建文件夹前面，各自内部再按名称。
    if (ra !== rb) {
      if (ra === -1) return 1;
      if (rb === -1) return -1;
      return ra - rb;
    }
    return a.name.localeCompare(b.name, dateLocale());
  });
}
