"use client";

import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Archive, Check, Flag, Loader2, Mail, MailOpen, Paperclip, Pin, RefreshCw, Star, Trash2 } from "lucide-react";

import { AttachmentChips, OtpChip } from "@/components/email-chips";
import { dateGroupLabel } from "@/components/email-list";
import { useI18n } from "@/components/locale-provider";
import { TagChips, TaskFlagIcon } from "@/components/message-tags";
import { SenderAvatar } from "@/components/sender-avatar";
import { SignatureMark } from "@/components/signature-badge";
import { Skeleton } from "@/components/ui/skeleton";
import type { EmailSummary } from "@/lib/api";
import { dateGroups as groupRowsByDate } from "@/lib/date-groups";
import { emailKey } from "@/lib/email-key";
import { displayAddressList, listDate } from "@/lib/format";
import { t } from "@/lib/i18n";
import { taskFlagState, useMessageMarks } from "@/lib/message-tags";
import { SELECTED_ROW } from "@/lib/selection";
import { threadKey, threadRows } from "@/lib/thread-rows";
import { MOVE_EASE, reducedMotion } from "@/lib/touch-drag";
import { useListGestures, type SwipeSide } from "@/lib/use-list-gestures";
import { cn } from "@/lib/utils";

/** 左滑露出的每个按钮的宽度。 */
const ACTION_WIDTH = 80;

interface Props {
  emails: EmailSummary[];
  selectedKey: string;
  loading: boolean;
  hasMore: boolean;
  flat: boolean;
  dateGroups: boolean;
  showRecipients: boolean;
  emptyState: React.ReactNode;
  /** 正在多选: 点行是勾选, 头像换成勾选圈。 */
  selecting: boolean;
  checked: Set<string>;
  onToggleCheck: (key: string) => void;
  /** 长按一行。 */
  onStartSelect: (key: string) => void;
  onOpen: (key: string) => void;
  onDelete: (key: string) => void;
  /** 不给时左滑只有删除 (草稿、归档等)。 */
  onArchive?: (key: string) => void;
  onSetRead: (key: string, read: boolean) => void;
  onRefresh: () => Promise<unknown>;
  onLoadMore: () => void;
  onScrollContainer: (el: HTMLDivElement | null) => void;
  onScrolledAway: (away: boolean) => void;
  whereOf?: (email: EmailSummary) => string;
  accountOf?: (email: EmailSummary) => { label?: string; title: string; color?: string } | null;
}

/**
 * 手机上的邮件列表。与桌面的 EmailList 共用会话合并、日期分组与格式化, 界面与操作另写:
 * 整行一个点按目标, 行里不放只有悬停才出现的小按钮; 会话不在列表里展开, 在阅读页里切换往来 (ThreadStrip)。
 */
export function MobileEmailList(props: Props) {
  useI18n();
  const {
    emails, selectedKey, loading, hasMore, flat, dateGroups, showRecipients, emptyState, selecting, checked,
    onArchive, onLoadMore, onScrollContainer, onScrolledAway, whereOf, accountOf,
  } = props;
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const indicator = useRef<HTMLSpanElement>(null);
  const sentinel = useRef<HTMLDivElement>(null);
  const setScrollEl = useCallback(
    (el: HTMLDivElement | null) => {
      setScroller(el);
      onScrollContainer(el);
    },
    [onScrollContainer],
  );

  const rows = useMemo(() => threadRows(emails, flat), [emails, flat]);
  const groups = useMemo(
    () => (dateGroups ? groupRowsByDate(rows, (r) => r.head.receivedAt, (r) => r.head.isPinned, new Date()) : null),
    [rows, dateGroups],
  );
  const unreadOf = (key: string) => rows.find((r) => emailKey(r.head) === key)?.unread ?? false;

  const gestures = useListGestures({
    scroller,
    indicator,
    swipeable: !selecting,
    trailingWidth: onArchive ? ACTION_WIDTH * 2 : ACTION_WIDTH,
    onLongPress: props.onStartSelect,
    onLeading: (key) => props.onSetRead(key, unreadOf(key)),
    onRefresh: props.onRefresh,
  });

  const reportScroll = useCallback(() => {
    onScrolledAway(!!scroller && scroller.scrollTop > scroller.clientHeight);
  }, [scroller, onScrolledAway]);
  useEffect(reportScroll, [reportScroll, emails, loading]);

  useEffect(() => {
    const el = sentinel.current;
    if (!el || !scroller || !hasMore || loading) return;
    const io = new IntersectionObserver((entries) => entries[0]?.isIntersecting && onLoadMore(), {
      root: scroller,
      rootMargin: "0px 0px 1200px 0px",
    });
    io.observe(el);
    return () => io.disconnect();
  }, [scroller, hasMore, loading, onLoadMore]);

  // 从通知、链接打开的邮件可能在屏幕外: 返回列表 (重新显示) 时把它滚进视野, 每封只滚一次。
  const scrolledTo = useRef("");
  useEffect(() => {
    if (!scroller || !selectedKey || scrolledTo.current === selectedKey) return;
    const target = emails.find((e) => emailKey(e) === selectedKey);
    const head = target && rows.find((r) => threadKey(r.head) === threadKey(target))?.head;
    const row = scroller.querySelector(`[data-email-key="${CSS.escape(head ? emailKey(head) : selectedKey)}"]`);
    if (!row) return;
    const observer = new ResizeObserver(() => {
      if (row.getClientRects().length === 0) return;
      observer.disconnect();
      scrolledTo.current = selectedKey;
      row.scrollIntoView({ block: "nearest" });
    });
    observer.observe(row);
    return () => observer.disconnect();
  }, [scroller, selectedKey, emails, rows]);

  // 事件挂在列表上, 行只收数据: 上百行的列表里勾选、横滑一行不必重画其它行。
  const onClick = (e: React.MouseEvent) => {
    const target = e.target as Element;
    const key = target.closest<HTMLElement>("[data-thread-row]")?.dataset.threadRow;
    if (!key) return;
    const action = target.closest<HTMLElement>("[data-swipe-action]")?.dataset.swipeAction;
    if (action) {
      const run = () => (action === "archive" ? onArchive?.(key) : props.onDelete(key));
      const li = target.closest<HTMLElement>("[data-thread-row]")!;
      gestures.close();
      if (reducedMotion()) {
        run();
        return;
      }
      // 行先收起再真的移走, 下面的行跟着补上来。没移走 (回收站里取消了确认) 时动画撤掉, 行恢复原样。
      const anim = li.animate([{ height: `${li.offsetHeight}px`, opacity: 1 }, { height: "0px", opacity: 0 }], { duration: 200, easing: MOVE_EASE, fill: "forwards" });
      anim.onfinish = () => {
        run();
        window.setTimeout(() => anim.cancel(), 300);
      };
      return;
    }
    if (gestures.takeConsumed()) return;
    if (selecting) props.onToggleCheck(key);
    else props.onOpen(key);
  };

  const empty = !loading && emails.length === 0;
  return (
    <div className="bg-background relative h-full overflow-hidden">
      <div aria-hidden={!gestures.refreshing} className="absolute inset-x-0 top-0 flex h-13 items-center justify-center">
        <span ref={indicator} className="text-muted-foreground opacity-0">
          {gestures.refreshing ? <Loader2 className="size-5 animate-spin" aria-label={t("正在同步")} /> : <RefreshCw className="size-5" />}
        </span>
      </div>
      <div
        ref={setScrollEl}
        onScroll={reportScroll}
        data-mail-list=""
        className="bg-background relative h-full overflow-x-hidden overflow-y-auto"
      >
        {empty ? (
          emptyState
        ) : (
          // 底部留出悬浮的写信按钮, 最后一行不被盖住。
          <ul
            className="flex flex-col pb-20"
            onClick={onClick}
            onContextMenu={(e) => {
              // Android 长按与窄窗口里的右键都走这里; iOS 的长按由 useListGestures 计时。
              const key = (e.target as Element).closest<HTMLElement>("[data-thread-row]")?.dataset.threadRow;
              if (!key) return;
              e.preventDefault();
              if (!selecting) props.onStartSelect(key);
            }}
          >
            {rows.map(({ head, unread }, i) => {
              const key = emailKey(head);
              const account = accountOf?.(head) ?? null;
              return (
                <Fragment key={key}>
                  {groups && groups[i] !== groups[i - 1] && (
                    <li className="bg-background text-muted-foreground sticky top-0 z-10 px-4 pt-4 pb-1.5 text-[13px] font-semibold">
                      {dateGroupLabel(groups[i])}
                    </li>
                  )}
                  <Row
                    id={key}
                    email={head}
                    unread={unread}
                    flat={flat}
                    showRecipients={showRecipients}
                    where={whereOf?.(head) ?? ""}
                    accountLabel={account?.label ?? ""}
                    accountColor={account?.color ?? ""}
                    selecting={selecting}
                    checked={checked.has(key)}
                    swiped={gestures.swiped?.key === key ? gestures.swiped.side : null}
                    archivable={!!onArchive}
                  />
                </Fragment>
              );
            })}
            {loading && [0, 1, 2, 3, 4, 5].map((i) => <RowSkeleton key={i} />)}
          </ul>
        )}
        <div ref={sentinel} className="h-px" />
      </div>
    </div>
  );
}

interface RowProps {
  id: string;
  email: EmailSummary;
  unread: boolean;
  flat: boolean;
  showRecipients: boolean;
  where: string;
  accountLabel: string;
  accountColor: string;
  selecting: boolean;
  checked: boolean;
  swiped: SwipeSide | null;
  archivable: boolean;
}

const Row = memo(function Row({
  id, email, unread, flat, showRecipients, where, accountLabel, accountColor, selecting, checked, swiped, archivable,
}: RowProps) {
  useI18n();
  const { taskFlags } = useMessageMarks();
  const toRecipients = showRecipients && !!email.to?.length;
  const party = toRecipients ? email.to : email.from;
  const count = flat ? 0 : (email.threadCount ?? 0);
  const drafts = Math.max(flat ? 0 : (email.draftCount ?? 0), email.isDraft ? 1 : 0);
  const flag = taskFlags ? taskFlagState(email) : "none";
  const names = displayAddressList(party) || t("(无发件人)");
  return (
    <li data-thread-row={id} className="border-border relative overflow-hidden border-b">
      {swiped === "trailing" && (
        <div className="absolute inset-y-0 right-0 flex">
          {archivable && (
            <SwipeAction action="archive" icon={Archive} label={t("归档")} className="bg-secondary text-foreground" />
          )}
          <SwipeAction action="delete" icon={Trash2} label={t("删除")} className="bg-destructive text-white" />
        </div>
      )}
      {swiped === "leading" && (
        <div aria-hidden className="bg-brand-soft text-brand-strong absolute inset-0 flex items-center pl-6">
          <span className="flex w-16 flex-col items-center gap-1 text-xs font-medium">
            {unread ? <MailOpen className="size-5" /> : <Mail className="size-5" />}
            {unread ? t("已读") : t("未读")}
          </span>
        </div>
      )}
      <div
        role={selecting ? "checkbox" : "button"}
        aria-checked={selecting ? checked : undefined}
        tabIndex={0}
        data-email-key={id}
        data-swipe-row={id}
        onKeyDown={(e) => {
          if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
          e.preventDefault();
          e.currentTarget.click();
        }}
        className={cn(
          "bg-background relative flex gap-3 py-3 pr-4 pl-4 text-left focus-visible:outline-none",
          checked && SELECTED_ROW,
        )}
      >
        {accountColor && <span aria-hidden className="absolute inset-y-0 left-0 w-1" style={{ backgroundColor: accountColor }} />}
        <span className="relative mt-0.5 flex w-10 shrink-0 flex-col items-center">
          {selecting ? (
            <span className="flex size-10 items-center justify-center">
              <span
                className={cn(
                  "flex size-6 items-center justify-center rounded-full border-2",
                  checked ? "bg-brand-strong border-brand-strong text-background" : "border-muted-foreground/50",
                )}
              >
                {checked && <Check className="size-4" strokeWidth={3} />}
              </span>
            </span>
          ) : (
            <SenderAvatar email={party?.[0]?.email ?? ""} name={party?.[0]?.name} className="size-10 text-sm" />
          )}
          {unread && !selecting && (
            <span className="bg-accent ring-background absolute -top-0.5 -left-0.5 size-3 rounded-full ring-2" aria-label={t("未读")} />
          )}
          {accountLabel && (
            <span className="text-foreground-subtle mt-1 max-w-13 truncate text-[11px] leading-4">{accountLabel}</span>
          )}
        </span>

        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex items-center gap-2">
            <span className={cn("min-w-0 flex-1 truncate text-base leading-6", unread && "font-semibold")}>
              {toRecipients ? t("致：{0}", names) : names}
            </span>
            {count > 1 && (
              <span
                className="bg-muted text-muted-foreground flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full px-1.5 text-xs tabular-nums"
                aria-label={t("此会话共 {0} 封", count)}
              >
                {count}
              </span>
            )}
            <span className="text-foreground-subtle shrink-0 text-[13px] tabular-nums">{listDate(email.receivedAt)}</span>
          </span>
          <span className="flex items-center gap-1.5">
            <span className={cn("min-w-0 flex-1 truncate text-[15px] leading-5.5", unread && "font-medium")}>
              {drafts > 0 && (
                <span className="text-destructive-strong">{drafts > 1 ? t("[草稿：{0}]", drafts) : t("[草稿]")} </span>
              )}
              {email.subject || t("(无主题)")}
            </span>
            {email.hasAttachment && <Paperclip className="text-muted-foreground size-4 shrink-0" aria-label={t("附件")} />}
            {email.signed && count < 2 && <SignatureMark email={email} className="size-4" />}
            {email.isPinned && <Pin className="text-accent size-4 shrink-0" aria-label={t("已固定")} />}
            {taskFlags ? (
              flag !== "none" && <TaskFlagIcon state={flag} className="size-4 shrink-0" />
            ) : (
              email.isFlagged && <Star className="fill-chart-4 text-chart-4 size-4 shrink-0" aria-label={t("星标")} />
            )}
          </span>
          <span className="flex min-w-0 items-center gap-1.5">
            <span className="text-muted-foreground min-w-0 flex-1 truncate text-sm leading-5">{email.preview}</span>
            <TagChips labels={email.labels} max={1} className="max-w-[45%] shrink-0" />
          </span>
          {where && <span className="text-foreground-subtle truncate text-xs leading-5">{where}</span>}
          {(email.code || (email.attachmentNames?.length ?? 0) > 0) && (
            <span className="mt-1 flex min-w-0 items-center gap-1.5 overflow-hidden">
              {email.code && <OtpChip code={email.code} size="lg" />}
              {!!email.attachmentNames?.length && <AttachmentChips names={email.attachmentNames} />}
            </span>
          )}
        </span>
      </div>
    </li>
  );
});

function SwipeAction({ action, icon: Icon, label, className }: { action: string; icon: typeof Flag; label: string; className: string }) {
  return (
    <button
      type="button"
      data-swipe-action={action}
      className={cn("flex flex-col items-center justify-center gap-1 text-xs font-medium", className)}
      style={{ width: ACTION_WIDTH }}
    >
      <Icon className="size-5" />
      {label}
    </button>
  );
}

function RowSkeleton() {
  return (
    <li className="border-border flex gap-3 border-b px-4 py-3">
      <Skeleton className="mt-0.5 size-10 rounded-full" />
      <div className="flex flex-1 flex-col gap-2 pt-1">
        <Skeleton className="h-4 w-2/5" />
        <Skeleton className="h-4 w-4/5" />
        <Skeleton className="h-3.5 w-3/5" />
      </div>
    </li>
  );
}
