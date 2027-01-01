"use client";

import { useEffect, useState } from "react";
import { Archive, ChevronDown, ChevronLeft, Ellipsis, Flag, FolderInput, Forward, Mail, Reply, ReplyAll, Star, Trash2 } from "lucide-react";

import { AddressChip } from "@/components/address-chip";
import { TaskFlagMenu, type ToolbarActions } from "@/components/email-toolbar";
import { useI18n } from "@/components/locale-provider";
import { ActionBar, ActionButton, BarButton, MOBILE_BAR } from "@/components/mobile-mail/bar";
import { SenderAvatar } from "@/components/sender-avatar";
import { SignatureBadge } from "@/components/signature-badge";
import { useMobilePaneNav } from "@/components/pane-layout";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Skeleton } from "@/components/ui/skeleton";
import { api, type Address, type EmailDetail, type EmailSummary } from "@/lib/api";
import { dateTime, displayAddress, listDate } from "@/lib/format";
import { t } from "@/lib/i18n";
import { taskFlagState, useMessageMarks } from "@/lib/message-tags";
import { SELECTED_ROW } from "@/lib/selection";
import { cn } from "@/lib/utils";

/** 阅读页顶栏: 返回在左; 右边只放不离开这封信的两个标记, 其余操作都在贴底的操作栏里。 */
export function MobileReaderBar({ email, actions }: { email: EmailDetail | null; actions: ToolbarActions | null }) {
  useI18n();
  const nav = useMobilePaneNav();
  const { taskFlags } = useMessageMarks();
  return (
    <header className={MOBILE_BAR}>
      {nav?.back && <BarButton icon={ChevronLeft} label={t("返回")} onClick={nav.back} />}
      {/* 主题滚出屏幕后在顶栏里接着显示 (data-scrolled 由 pane-layout 打上)。 */}
      <span
        aria-hidden
        className="min-w-0 flex-1 truncate text-base font-semibold opacity-0 transition-opacity duration-200 [[data-scrolled=far]_&]:opacity-100"
      >
        {email?.subject || (email ? t("(无主题)") : "")}
      </span>
      {email && actions && (
        <>
          <BarButton icon={Mail} label={t("标为未读")} onClick={actions.markUnread} />
          {taskFlags ? (
            <TaskFlagMenu state={taskFlagState(email)} onSet={actions.taskFlag}>
              <BarButton
                icon={Flag}
                label={t("待办旗标")}
                className={taskFlagState(email) === "flagged" ? "text-[var(--account-red)] [&_svg]:fill-current" : undefined}
              />
            </TaskFlagMenu>
          ) : (
            <BarButton
              icon={Star}
              label={email.isFlagged ? t("取消星标") : t("加星标")}
              className={email.isFlagged ? "text-chart-4 [&_svg]:fill-current" : undefined}
              onClick={actions.toggleFlag}
            />
          )}
        </>
      )}
    </header>
  );
}

/** 邮件还没读出来时的骨架, 与真实版式同形; 推入动画期间不闪加载圈。 */
export function MobileReaderSkeleton() {
  useI18n();
  return (
    <div className="flex h-full flex-col" aria-label={t("载入中")}>
      <MobileReaderBar email={null} actions={null} />
      <div className="flex flex-col gap-5 px-4 pt-5">
        <Skeleton className="h-6 w-4/5" />
        <div className="flex items-center gap-3">
          <Skeleton className="size-11 rounded-full" />
          <div className="flex flex-1 flex-col gap-2">
            <Skeleton className="h-4 w-2/5" />
            <Skeleton className="h-3.5 w-3/5" />
          </div>
        </div>
        {["w-full", "w-11/12", "w-full", "w-2/3"].map((w, i) => (
          <Skeleton key={i} className={cn("h-4", w)} />
        ))}
      </div>
    </div>
  );
}

/**
 * 阅读页贴底的操作栏, 在拇指够得着的地方。第二格看这封信: 收件人不止自己时是「全部回复」, 否则是「转发」;
 * 另一个在「更多」里 (children, 见 EmailToolbar 的 ToolbarMenuItems)。
 */
export function MobileReaderActions({
  actions,
  replyAll,
  archivable,
  moveItems,
  children,
}: {
  actions: ToolbarActions;
  replyAll: boolean;
  /** 已经在归档里时第三格换成「移动」。 */
  archivable: boolean;
  moveItems: React.ReactNode;
  children: React.ReactNode;
}) {
  useI18n();
  return (
    <ActionBar label={t("邮件操作")}>
      <ActionButton icon={Reply} label={t("回复")} onClick={actions.reply} />
      {replyAll ? (
        <ActionButton icon={ReplyAll} label={t("全部回复")} onClick={actions.replyAll} />
      ) : (
        <ActionButton icon={Forward} label={t("转发")} onClick={actions.forward} />
      )}
      {archivable ? (
        <ActionButton icon={Archive} label={t("归档")} onClick={actions.archive} />
      ) : (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <ActionButton icon={FolderInput} label={t("移动")} />
          </DropdownMenuTrigger>
          <DropdownMenuContent>{moveItems}</DropdownMenuContent>
        </DropdownMenu>
      )}
      <ActionButton icon={Trash2} label={t("删除")} onClick={actions.trash} />
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <ActionButton icon={Ellipsis} label={t("更多")} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">{children}</DropdownMenuContent>
      </DropdownMenu>
    </ActionBar>
  );
}

/** 发件人一行: 名字点开看地址, 「收件人」整行点开看完整详情 (全部地址、时间、邮件头)。 */
export function MobileSenderRow({
  email,
  accountId,
  own,
  open,
  onToggle,
}: {
  email: EmailDetail;
  accountId: string;
  own: Set<string>;
  open: boolean;
  onToggle: () => void;
}) {
  useI18n();
  const sender = email.from?.[0];
  const isOwn = (a: Address) => own.has((a.email ?? "").toLowerCase());
  const to = [...(email.to ?? []), ...(email.cc ?? [])].map((a) => (isOwn(a) ? t("我") : displayAddress(a))).join("、");
  return (
    <div className="flex items-start gap-3">
      <SenderAvatar email={sender?.email ?? ""} name={sender?.name} className="size-11 shrink-0 text-sm" />
      <div className="min-w-0 flex-1">
        <div className="flex min-h-6 items-center gap-2">
          <span className="flex min-w-0 flex-1 items-center gap-1.5">
            {sender?.email ? (
              <AddressChip
                address={sender}
                own={isOwn(sender)}
                accountId={accountId}
                label={displayAddress(sender)}
                className="text-foreground min-w-0 truncate text-left text-base font-semibold"
              />
            ) : (
              <span className="text-base font-semibold">{displayAddress(sender)}</span>
            )}
            <SignatureBadge accountId={accountId} email={email} />
          </span>
          <span className="text-muted-foreground shrink-0 text-[13px] tabular-nums">{dateTime(email.receivedAt, { year: "auto" })}</span>
        </div>
        <button
          type="button"
          data-touch-target=""
          aria-expanded={open}
          onClick={onToggle}
          className="text-muted-foreground flex w-full items-center gap-1 py-0.5 text-left text-sm"
        >
          <span className="min-w-0 truncate">
            {t("收件人：")}
            {to || t("(未列出)")}
          </span>
          <ChevronDown className={cn("size-4 shrink-0 transition-transform", open && "rotate-180")} />
        </button>
      </div>
    </div>
  );
}

/** 展开着的是哪个会话: 在会话里换一封时阅读页重新挂载, 列表仍保持展开。 */
let openThread = "";

/**
 * 会话里的其它往来, 放在主题下面: 手机列表不展开会话, 从这里切换 (从早到晚)。
 * 除了正开着的这封还有未读时直接展开, 否则那些未读没处看到。
 */
export function ThreadStrip({ email, onOpen }: { email: EmailDetail; onOpen: (member: EmailSummary) => void }) {
  useI18n();
  const thread = `${email.accountId}/${email.threadId}`;
  const [members, setMembers] = useState<EmailSummary[]>([]);
  const [open, setOpen] = useState(openThread === thread);
  useEffect(() => {
    if (!email.threadId) return;
    let alive = true;
    api
      .threadEmails(email.accountId, email.id)
      .then((list) => {
        if (!alive) return;
        const all = [...(list ?? [])].sort((a, b) => new Date(a.receivedAt).getTime() - new Date(b.receivedAt).getTime());
        setMembers(all);
        if (all.some((m) => m.isUnread && m.id !== email.id)) setOpen(true);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [email.accountId, email.threadId, email.id]);
  if (members.length < 2) return null;
  const toggle = () => {
    openThread = open ? "" : thread;
    setOpen(!open);
  };
  return (
    <section className="border-border bg-card overflow-hidden rounded-lg border">
      <button type="button" aria-expanded={open} onClick={toggle} className="flex h-11 w-full items-center gap-2 px-3 text-left text-sm font-medium">
        <span className="flex-1">{t("此会话共 {0} 封", members.length)}</span>
        <ChevronDown className={cn("text-muted-foreground size-4 transition-transform", open && "rotate-180")} />
      </button>
      {open && (
        <ul className="border-border divide-border divide-y border-t">
          {members.map((m) => {
            const current = m.id === email.id;
            return (
              <li key={m.id}>
                <button
                  type="button"
                  aria-current={current ? "true" : undefined}
                  disabled={current}
                  onClick={() => {
                    openThread = thread;
                    onOpen(m);
                  }}
                  className={cn("flex w-full items-center gap-3 px-3 py-2.5 text-left", current && SELECTED_ROW)}
                >
                  <span className="relative shrink-0">
                    <SenderAvatar email={m.from?.[0]?.email ?? ""} name={m.from?.[0]?.name} className="size-8" />
                    {m.isUnread && !current && (
                      <span className="bg-accent ring-card absolute -top-0.5 -left-0.5 size-2.5 rounded-full ring-2" aria-label={t("未读")} />
                    )}
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="flex items-center gap-2">
                      <span className={cn("min-w-0 flex-1 truncate text-[15px]", m.isUnread && !current && "font-semibold")}>
                        {displayAddress(m.from?.[0]) || t("(无发件人)")}
                      </span>
                      <span className="text-foreground-subtle shrink-0 text-[13px] tabular-nums">{listDate(m.receivedAt)}</span>
                    </span>
                    <span className="text-muted-foreground truncate text-[13px]">
                      {m.isDraft && <span className="text-destructive-strong">{t("[草稿]")} </span>}
                      {m.preview}
                    </span>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
