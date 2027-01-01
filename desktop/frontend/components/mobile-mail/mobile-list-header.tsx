"use client";

import { useEffect, useRef, useState } from "react";
import { ArrowLeft, CheckCheck, CircleCheck, EllipsisVertical, ListFilter, Loader2, Menu, MessagesSquare, RefreshCw, Search, X } from "lucide-react";

import { useI18n } from "@/components/locale-provider";
import { BarButton, MOBILE_BAR } from "@/components/mobile-mail/bar";
import { useMobilePaneNav } from "@/components/pane-layout";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { t } from "@/lib/i18n";
import { useBackAction } from "@/lib/native-back";

interface Props {
  /** 当前列表的名字 (收件箱) 与它属于哪 (全部账号、某个邮箱)。 */
  title: string;
  subtitle: string;
  syncing: boolean;
  onSync: () => void;
  onSelect: () => void;
  /** 当前列表没有未读时为 null。 */
  onMarkAllRead: (() => void) | null;
  /** 草稿、定时发送总是逐封, 不给开关。 */
  conversations: { on: boolean; set: (on: boolean) => void } | null;
  search: {
    open: boolean;
    query: string;
    busy: boolean;
    filterCount: number;
    filterOpen: boolean;
    onOpen: () => void;
    /** 退出搜索: 清掉文字与条件。 */
    onClose: () => void;
    onQuery: (q: string) => void;
    onToggleFilter: () => void;
    inputRef: React.RefObject<HTMLInputElement | null>;
  };
  /** 正在多选时换成「取消 / 已选 N 封 / 全选」。 */
  selection: { count: number; all: boolean; onAll: () => void; onCancel: () => void } | null;
}

export function MobileListHeader(props: Props) {
  if (props.selection) return <SelectionHeader {...props.selection} />;
  if (props.search.open) return <SearchHeader {...props.search} />;
  return <FolderHeader {...props} />;
}

function FolderHeader({ title, subtitle, syncing, onSync, onSelect, onMarkAllRead, conversations, search }: Props) {
  useI18n();
  const nav = useMobilePaneNav();
  const openFolders = () => nav?.openSidebar?.();
  return (
    <header className={MOBILE_BAR}>
      <BarButton icon={Menu} label={t("文件夹列表")} onClick={openFolders} />
      <button
        type="button"
        onClick={openFolders}
        className="flex h-full min-w-0 flex-1 flex-col justify-center text-left focus-visible:outline-none"
      >
        <span className="truncate text-lg leading-6 font-semibold">{title}</span>
        {subtitle && <span className="text-muted-foreground truncate text-xs leading-4">{subtitle}</span>}
      </button>
      {syncing && <Loader2 className="text-muted-foreground size-5 shrink-0 animate-spin" aria-label={t("正在同步")} />}
      <BarButton icon={Search} label={t("搜索邮件")} onClick={search.onOpen} />
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <BarButton icon={EllipsisVertical} label={t("更多")} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-56">
          <DropdownMenuItem onSelect={onSelect}>
            <CircleCheck />
            {t("选择邮件")}
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => onMarkAllRead?.()} disabled={!onMarkAllRead}>
            <CheckCheck />
            {t("全部标为已读")}
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={onSync} disabled={syncing}>
            <RefreshCw />
            {t("立即同步")}
          </DropdownMenuItem>
          {conversations && (
            <DropdownMenuCheckboxItem checked={conversations.on} onCheckedChange={conversations.set}>
              <MessagesSquare />
              {t("按会话显示")}
            </DropdownMenuCheckboxItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </header>
  );
}

function SearchHeader({ query, busy, filterCount, filterOpen, onClose, onQuery, onToggleFilter, inputRef }: Props["search"]) {
  useI18n();
  const [el, setEl] = useState<HTMLElement | null>(null);
  useBackAction(onClose, el);
  // 点开搜索就弹键盘; 从阅读页返回时不再弹。
  const focused = useRef(false);
  useEffect(() => {
    if (focused.current) return;
    focused.current = true;
    if (!query) inputRef.current?.focus();
  }, [inputRef, query]);
  return (
    <header ref={setEl} className={MOBILE_BAR}>
      <BarButton icon={ArrowLeft} label={t("退出搜索")} onClick={onClose} />
      <div className="relative min-w-0 flex-1">
        <Input
          ref={inputRef}
          value={query}
          type="text"
          enterKeyHint="search"
          autoCapitalize="off"
          autoCorrect="off"
          onChange={(e) => onQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
            if (e.key === "Escape") onClose();
          }}
          placeholder={t("搜索邮件")}
          aria-label={t("搜索邮件")}
          className="h-11 rounded-full pr-11 pl-4"
        />
        <span className="absolute inset-y-0 right-0 flex items-center">
          {busy && !query ? null : query ? (
            <button
              type="button"
              onClick={() => {
                onQuery("");
                inputRef.current?.focus();
              }}
              aria-label={t("清除搜索")}
              className="text-muted-foreground flex size-11 items-center justify-center"
            >
              {busy ? <Loader2 className="size-5 animate-spin" /> : <X className="size-5" />}
            </button>
          ) : null}
        </span>
      </div>
      <span className="relative">
        <BarButton
          icon={ListFilter}
          label={filterCount > 0 ? t("搜索条件（{0}）", filterCount) : t("搜索条件")}
          aria-expanded={filterOpen}
          className={filterCount > 0 ? "text-brand-strong" : undefined}
          onClick={onToggleFilter}
        />
        {filterCount > 0 && <span aria-hidden className="bg-brand-strong absolute top-2 right-2 size-2 rounded-full" />}
      </span>
    </header>
  );
}

function SelectionHeader({ count, all, onAll, onCancel }: NonNullable<Props["selection"]>) {
  useI18n();
  const [el, setEl] = useState<HTMLElement | null>(null);
  useBackAction(onCancel, el);
  return (
    <header ref={setEl} className={MOBILE_BAR}>
      <BarButton icon={X} label={t("取消选择")} onClick={onCancel} />
      <h1 className="min-w-0 flex-1 truncate text-lg font-semibold tabular-nums">
        {count > 0 ? t("已选{0}封", count) : t("选择邮件")}
      </h1>
      <Button variant="ghost" className="text-brand-strong h-11 px-3 text-base" onClick={onAll}>
        {all ? t("全不选") : t("全选")}
      </Button>
    </header>
  );
}
