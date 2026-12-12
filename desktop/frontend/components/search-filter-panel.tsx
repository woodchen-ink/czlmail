"use client";

import { t } from "@/lib/i18n";
import { useId, type ReactNode } from "react";
import { Check, Flag, Mail, MailOpen, Paperclip, RotateCcw, Star, Tag } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { OptionSelect } from "@/components/option-select";
import {
  SEARCH_SCOPES,
  activeFilterCount,
  hasCurrentMailbox,
  type DatePreset,
  type SearchFilters,
  type SearchScopeKind,
  type SizePreset,
} from "@/lib/search-scope";
import { cn } from "@/lib/utils";

/** 搜索范围在「搜索范围」下拉里的名字。 */
export function searchScopeLabel(kind: SearchScopeKind): string {
  switch (kind) {
    case "folder":
      return t("当前文件夹");
    case "subfolders":
      return t("当前文件夹及子文件夹");
    case "account":
      return t("当前邮箱");
    case "nojunk":
      return t("除垃圾邮件和已删除外的全部文件夹");
    case "all":
      return t("全部邮箱");
  }
}

/**
 * 邮件列表上方的搜索面板 (搜索框右侧的筛选按钮打开): 一排快速筛选, 下面是逐项条件与搜索范围。
 * 改动随改随搜 (文字条件经搜索的防抖), 点「搜索」时列表已经是结果, 只把面板收起。
 */
export function SearchFilterPanel({
  filters,
  onChange,
  onClear,
  onDone,
  scope,
  onScope,
  unifiedView,
  taskFlags,
  hasTags,
}: {
  filters: SearchFilters;
  onChange: (patch: Partial<SearchFilters>) => void;
  onClear: () => void;
  onDone: () => void;
  scope: SearchScopeKind;
  onScope: (scope: SearchScopeKind) => void;
  /** 当前的统一视图; 统一视图里没有「当前邮箱」。 */
  unifiedView: string;
  /** 待办旗标模式: 「星标」叫「带旗标」。 */
  taskFlags: boolean;
  /** 设了标签才有「无标签」。 */
  hasTags: boolean;
}) {
  const id = useId();
  const count = activeFilterCount(filters);
  const noMailbox = !hasCurrentMailbox(unifiedView);

  const row = (key: string, label: string, field: ReactNode) => (
    <>
      <label htmlFor={`${id}-${key}`} className="text-muted-foreground text-xs leading-tight">
        {label}
      </label>
      <div className="min-w-0">{field}</div>
    </>
  );
  const text = (key: "from" | "to" | "subject" | "body", placeholder?: string) => (
    <Input
      id={`${id}-${key}`}
      value={filters[key]}
      placeholder={placeholder}
      onChange={(e) => onChange({ [key]: e.target.value })}
      className="h-8 text-sm"
    />
  );

  return (
    <form
      className="border-border bg-background flex max-h-[65%] shrink-0 flex-col gap-3 overflow-y-auto border-b px-3 py-3"
      onSubmit={(e) => {
        e.preventDefault();
        onDone();
      }}
      onKeyDown={(e) => {
        // 下拉框开着时 Esc 只关下拉框 (它的浮层在 React 树里仍是这里的子节点, 事件会冒上来)。
        if (e.key === "Escape" && !e.defaultPrevented) {
          e.stopPropagation();
          onDone();
        }
      }}
    >
      <div className="flex flex-wrap gap-1.5" role="group" aria-label={t("快速筛选")}>
        <Chip
          icon={<Mail className="size-3.5" />}
          label={t("未读")}
          on={filters.read === "unread"}
          onClick={() => onChange({ read: filters.read === "unread" ? "" : "unread" })}
        />
        <Chip
          icon={<MailOpen className="size-3.5" />}
          label={t("已读")}
          on={filters.read === "read"}
          onClick={() => onChange({ read: filters.read === "read" ? "" : "read" })}
        />
        <Chip
          icon={taskFlags ? <Flag className="size-3.5" /> : <Star className="size-3.5" />}
          label={taskFlags ? t("带旗标") : t("星标")}
          on={filters.flagged}
          onClick={() => onChange({ flagged: !filters.flagged })}
        />
        <Chip
          icon={<Paperclip className="size-3.5" />}
          label={t("有附件")}
          on={filters.attachment}
          onClick={() => onChange({ attachment: !filters.attachment })}
        />
        {hasTags && (
          <Chip
            icon={<Tag className="size-3.5" />}
            label={t("无标签")}
            on={filters.untagged}
            onClick={() => onChange({ untagged: !filters.untagged })}
          />
        )}
      </div>

      <div className="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 gap-y-2">
        {row("from", t("发件人"), text("from", t("名字或地址的一部分")))}
        {row("to", t("收件人"), text("to", t("名字或地址的一部分")))}
        {row("subject", t("主题"), text("subject"))}
        {row("body", t("包含字词"), text("body"))}

        {row(
          "date",
          t("日期"),
          <OptionSelect
            id={`${id}-date`}
            value={filters.date}
            onChange={(v) => onChange({ date: v as DatePreset })}
            options={[
              ["any", t("任何时间")],
              ["7", t("最近 7 天")],
              ["30", t("最近 30 天")],
              ["365", t("最近一年")],
              ["custom", t("自定义范围")],
            ]}
            className="h-8 w-full"
          />,
        )}
        {filters.date === "custom" && (
          <div className="col-start-2 grid grid-cols-2 gap-2">
            <Input
              type="date"
              aria-label={t("开始日期")}
              title={t("开始日期")}
              value={filters.after}
              onChange={(e) => onChange({ after: e.target.value })}
              className="h-8 text-sm"
            />
            <Input
              type="date"
              aria-label={t("结束日期")}
              title={t("结束日期")}
              value={filters.before}
              onChange={(e) => onChange({ before: e.target.value })}
              className="h-8 text-sm"
            />
          </div>
        )}

        {row(
          "size",
          t("大小"),
          <div className="flex gap-2">
            <OptionSelect
              id={`${id}-size`}
              value={filters.size}
              onChange={(v) => onChange({ size: v as SizePreset })}
              options={[
                ["any", t("任意大小")],
                ["larger", t("大于")],
                ["smaller", t("小于")],
              ]}
              className="h-8 min-w-0 flex-1"
            />
            {filters.size !== "any" && (
              <div className="flex w-28 shrink-0 items-center gap-1.5">
                {/* 文字框而非 number: number 框在英文环境里不收小数逗号 (0,5)。 */}
                <Input
                  inputMode="decimal"
                  aria-label={t("大小（MB）")}
                  value={filters.sizeMb}
                  onChange={(e) => onChange({ sizeMb: e.target.value })}
                  className="h-8 text-sm"
                />
                <span className="text-muted-foreground text-xs">MB</span>
              </div>
            )}
          </div>,
        )}

        {row(
          "scope",
          t("搜索范围"),
          <OptionSelect
            id={`${id}-scope`}
            // 统一视图里没有当前邮箱, 「当前邮箱」不列出, 实际按全部邮箱搜。
            value={noMailbox && scope === "account" ? "all" : scope}
            onChange={(v) => onScope(v as SearchScopeKind)}
            options={SEARCH_SCOPES.filter((k) => !(noMailbox && k === "account")).map((k) => [k, searchScopeLabel(k)] as const)}
            className="h-8 w-full"
          />,
        )}
      </div>

      <div className="flex items-center justify-end gap-2">
        {count > 0 && (
          <Button type="button" variant="ghost" size="sm" onClick={onClear} className="text-muted-foreground h-8 px-2.5 text-xs">
            <RotateCcw className="size-3.5" />
            {t("全部清除")}
          </Button>
        )}
        <Button type="submit" size="sm" className="h-8 px-4 text-xs">
          {t("搜索")}
        </Button>
      </div>
    </form>
  );
}

function Chip({ icon, label, on, onClick }: { icon: ReactNode; label: string; on: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-pressed={on}
      onClick={onClick}
      className={cn(
        "inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs transition-colors",
        on
          ? "bg-brand-soft border-brand-strong/40 text-brand-strong"
          : "bg-background border-border text-muted-foreground hover:text-foreground hover:border-muted-foreground",
      )}
    >
      {on ? <Check className="size-3.5" /> : icon}
      {label}
    </button>
  );
}
