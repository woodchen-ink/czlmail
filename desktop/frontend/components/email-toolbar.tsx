"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import { formatKey, useShortcuts, type ShortcutAction } from "@/lib/shortcuts";
import { MobileNavButton } from "@/components/pane-layout";
import { MAIL_TOOLBAR_ROW } from "@/lib/mail-toolbar-layout";
import { useCompact } from "@/lib/use-compact";
import { useToolbarLabels } from "@/lib/use-toolbar-labels";

import {
  Archive,
  Code2,
  Download,
  Expand,
  FlagOff,
  FolderInput,
  Forward,
  Keyboard,
  Mail,
  MoreVertical,
  Paperclip,
  Printer,
  Reply,
  ReplyAll,
  ShieldAlert,
  ShieldCheck,
  Shrink,
  SquareArrowOutUpRight,
  Star,
  Sun,
  Tag,
  Trash2,
  Upload,
} from "lucide-react";

import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import type { EmailDetail, Mailbox } from "@/lib/api";
import { NewTagInput, TagDot, TaskFlagIcon } from "@/components/message-tags";
import { tagOptions, taskFlagState, useMessageMarks, type TaskFlagState } from "@/lib/message-tags";

export interface ToolbarActions {
  reply: () => void;
  replyAll: () => void;
  forward: () => void;
  forwardAsAttachment: () => void;
  archive: () => void;
  trash: () => void;
  move: (mailboxId: string) => void;
  setLabel: (label: string, set: boolean) => void;
  junk: (junk: boolean) => void;
  markUnread: () => void;
  toggleFlag: () => void;
  /** 待办旗标 (设置里打开「用旗标标记待办」时)。 */
  taskFlag: (state: TaskFlagState) => void;
  print: () => void;
  viewSource: () => void;
  exportEml: () => void;
  /** 下面三个只在主窗口里有, 单独打开的邮件窗口 (components/popout-window.tsx) 里不显示。 */
  importEml?: () => void;
  showShortcuts?: () => void;
  toggleFocus?: () => void;
  toggleBodyLight: () => void;
  /** 在新窗口中打开 (同 Outlook); 不给时不显示, 如已经在单独窗口里、手机上。 */
  openInWindow?: () => void;
}

interface Props {
  email: EmailDetail;
  mailboxes: Mailbox[];
  /** 当前所在邮箱的类别，垃圾箱里显示「不是垃圾邮件」。 */
  currentKind: string;
  labels: string[];
  focusMode: boolean;
  bodyAlwaysLight: boolean;
  actions: ToolbarActions;
}

export function EmailToolbar({
  email,
  mailboxes,
  currentKind,
  labels,
  focusMode,
  bodyAlwaysLight,
  actions,
}: Props) {
  const { locale } = useI18n();
  const { taskFlags } = useMessageMarks();
  const inJunk = currentKind === "junk";
  const keys = useShortcuts();
  /** 提示里显示动作的第一个键位; 用户把键位删光时不显示。 */
  const hint = (action: ShortcutAction) => (keys[action][0] ? formatKey(keys[action][0]) : undefined);
  // 手机上一行放不下全部按钮 (会横向滚动): 全部回复、垃圾邮件、标为未读、打印收进「更多」, 全屏阅读与快捷键不出现。
  const compact = useCompact();
  // 阅读栏放不下全部文字时按重要性从低到高一个个收起文字, 只留图标 (名称在提示里)。
  // collapse 是收起的先后: 标为未读最先, 回复最后。
  const ref = useToolbarLabels(`${locale}|${compact}|${taskFlags}|${inJunk}`);

  return (
    <div ref={ref} className={`${MAIL_TOOLBAR_ROW} gap-0.5 overflow-x-auto px-2`}>
      <MobileNavButton kind="back" />
      <Action icon={Reply} label={t("回复")} shortcut={hint("reply")} onClick={actions.reply} collapse={8} />
      {!compact && <Action icon={ReplyAll} label={t("全部回复")} shortcut={hint("replyAll")} onClick={actions.replyAll} />}
      <Action icon={Forward} label={t("转发")} shortcut={hint("forward")} onClick={actions.forward} collapse={5} />

      <Divider />

      <Action icon={Archive} label={t("归档")} shortcut={hint("archive")} onClick={actions.archive} collapse={6} />
      <Action icon={Trash2} label={t("删除")} shortcut={hint("trash")} onClick={actions.trash} collapse={7} />
      <MoveMenu mailboxes={mailboxes} onMove={actions.move} collapse={4} />
      <LabelMenu current={email.labels ?? []} known={labels} onSet={actions.setLabel} collapse={3} />
      {taskFlags && <TaskFlagMenu state={taskFlagState(email)} onSet={actions.taskFlag} shortcut={hint("toggleFlag")} collapse={2} />}
      {!compact &&
        (inJunk ? (
          <Action icon={ShieldCheck} label={t("不是垃圾邮件")} onClick={() => actions.junk(false)} collapse={1} />
        ) : (
          <Action icon={ShieldAlert} label={t("垃圾邮件")} shortcut={hint("junk")} onClick={() => actions.junk(true)} collapse={1} />
        ))}
      {!compact && <Action icon={Mail} label={t("标为未读")} shortcut={hint("markUnread")} onClick={actions.markUnread} collapse={0} />}

      <div className="min-w-2 flex-1" />

      {!compact && actions.openInWindow && (
        <Action icon={SquareArrowOutUpRight} label={t("在新窗口中打开")} onClick={actions.openInWindow} />
      )}
      {!compact && <Action icon={Printer} label={t("打印")} onClick={actions.print} />}
      {!compact && actions.toggleFocus && (
        <Action
          icon={focusMode ? Shrink : Expand}
          label={focusMode ? t("退出全屏阅读") : t("全屏阅读")}
          shortcut={focusMode ? "Esc" : undefined}
          onClick={actions.toggleFocus}
        />
      )}

      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon" className="size-8 shrink-0" aria-label={t("更多操作")}>
            <MoreVertical className="size-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-52">
          {compact && (
            <>
              <DropdownMenuItem onSelect={actions.replyAll}>
                <ReplyAll className="size-4" />
                {t("全部回复")}</DropdownMenuItem>
              <DropdownMenuItem onSelect={actions.markUnread}>
                <Mail className="size-4" />
                {t("标为未读")}</DropdownMenuItem>
              {inJunk ? (
                <DropdownMenuItem onSelect={() => actions.junk(false)}>
                  <ShieldCheck className="size-4" />
                  {t("不是垃圾邮件")}</DropdownMenuItem>
              ) : (
                <DropdownMenuItem onSelect={() => actions.junk(true)}>
                  <ShieldAlert className="size-4" />
                  {t("垃圾邮件")}</DropdownMenuItem>
              )}
              <DropdownMenuItem onSelect={actions.print}>
                <Printer className="size-4" />
                {t("打印")}</DropdownMenuItem>
              <DropdownMenuSeparator />
            </>
          )}
          {!taskFlags && (
            <DropdownMenuItem onSelect={actions.toggleFlag}>
              <Star className="size-4" />
              {email.isFlagged ? t("取消星标") : t("加星标")}
              <Kbd>S</Kbd>
            </DropdownMenuItem>
          )}
          <DropdownMenuItem onSelect={actions.viewSource}>
            <Code2 className="size-4" />
            {t("查看源码")}</DropdownMenuItem>
          <DropdownMenuCheckboxItem checked={bodyAlwaysLight} onCheckedChange={actions.toggleBodyLight}>
            <Sun className="size-4" />
            {t("正文始终亮色显示")}</DropdownMenuCheckboxItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={actions.forwardAsAttachment}>
            <Paperclip className="size-4" />
            {t("作为附件转发")}</DropdownMenuItem>
          <DropdownMenuItem onSelect={actions.exportEml}>
            <Download className="size-4" />
            {t("导出为 .eml")}</DropdownMenuItem>
          {actions.importEml && (
            <DropdownMenuItem onSelect={actions.importEml}>
              <Upload className="size-4" />
              {t("导入 .eml 或 .zip")}</DropdownMenuItem>
          )}
          {!compact && actions.showShortcuts && (
            <>
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={actions.showShortcuts}>
                <Keyboard className="size-4" />
                {t("键盘快捷键")}<Kbd>?</Kbd>
              </DropdownMenuItem>
            </>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

function Action({
  icon: Icon,
  label,
  shortcut,
  onClick,
  collapse,
}: {
  icon: typeof Reply;
  label: string;
  shortcut?: string;
  onClick: () => void;
  /** 有它时按钮带文字, 放不下时按这个序号收起 (见 useToolbarLabels); 没有时只有图标。 */
  collapse?: number;
}) {
  useI18n();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button {...labelButton(collapse)} onClick={onClick}
          aria-label={label}
        >
          <Icon className="size-4" />
          <Label collapse={collapse}>{label}</Label>
        </Button>
      </TooltipTrigger>
      <TooltipContent>
        {label}
        {shortcut && <span className="text-muted-foreground ml-2 font-mono">{shortcut}</span>}
      </TooltipContent>
    </Tooltip>
  );
}

function MoveMenu({
  mailboxes,
  onMove,
  collapse,
}: {
  mailboxes: Mailbox[];
  onMove: (id: string) => void;
  collapse?: number;
}) {
  useI18n();
  return (
    <DropdownMenu>
      <Tooltip>
        <TooltipTrigger asChild>
          <DropdownMenuTrigger asChild>
            <Button {...labelButton(collapse)} aria-label={t("移动")}>
              <FolderInput className="size-4" />
              <Label collapse={collapse}>{t("移动")}</Label>
            </Button>
          </DropdownMenuTrigger>
        </TooltipTrigger>
        <TooltipContent>{t("移动到文件夹")}</TooltipContent>
      </Tooltip>
      <DropdownMenuContent align="start" className="max-h-80 w-52 overflow-y-auto">
        <DropdownMenuLabel>{t("移动到")}</DropdownMenuLabel>
        {mailboxes.map((m) => (
          <DropdownMenuItem key={m.id} onSelect={() => onMove(m.id)}>
            {m.name}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** 标签菜单: 勾选打上或去掉, 底部输入名字新建。阅读栏里点标签也打开它 (children 作为触发按钮)。 */
export function LabelMenu({
  current,
  known,
  onSet,
  collapse,
  children,
}: {
  current: string[];
  known: string[];
  onSet: (label: string, set: boolean) => void;
  collapse?: number;
  children?: React.ReactNode;
}) {
  useI18n();
  const marks = useMessageMarks();
  const options = tagOptions(marks, current, known);

  return (
    <DropdownMenu>
      {children ? (
        <DropdownMenuTrigger asChild>{children}</DropdownMenuTrigger>
      ) : (
        <Tooltip>
          <TooltipTrigger asChild>
            <DropdownMenuTrigger asChild>
              <Button {...labelButton(collapse)} aria-label={t("标签")}>
                <Tag className="size-4" />
                <Label collapse={collapse}>{t("标签")}</Label>
              </Button>
            </DropdownMenuTrigger>
          </TooltipTrigger>
          <TooltipContent>{t("标签")}</TooltipContent>
        </Tooltip>
      )}
      <DropdownMenuContent align="start" className="w-56">
        <DropdownMenuLabel>{t("标签")}</DropdownMenuLabel>
        {options.length === 0 && (
          <p className="text-muted-foreground px-2 py-1.5 text-xs">{t("还没有标签")}</p>
        )}
        <div className="max-h-72 overflow-y-auto">
          {options.map((o) => (
            <DropdownMenuCheckboxItem
              key={o.keyword}
              checked={o.on}
              onCheckedChange={(checked) => onSet(o.keyword, checked)}
              // 勾选后不关闭菜单，方便一次打多个标签。
              onSelect={(e) => e.preventDefault()}
              title={o.name !== o.keyword ? o.keyword : undefined}
            >
              <TagDot color={o.color} className="size-2" />
              <span className="truncate">{o.name}</span>
            </DropdownMenuCheckboxItem>
          ))}
        </div>
        <DropdownMenuSeparator />
        <NewTagInput known={known} onAdd={(kw) => onSet(kw, true)} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** 待办旗标菜单 (同 Outlook 的「后续标志」, 不带日期)。 */
export function TaskFlagMenu({
  state,
  onSet,
  shortcut,
  collapse,
  children,
}: {
  state: TaskFlagState;
  onSet: (state: TaskFlagState) => void;
  shortcut?: string;
  collapse?: number;
  children?: React.ReactNode;
}) {
  useI18n();
  return (
    <DropdownMenu>
      {children ? (
        <DropdownMenuTrigger asChild>{children}</DropdownMenuTrigger>
      ) : (
        <Tooltip>
          <TooltipTrigger asChild>
            <DropdownMenuTrigger asChild>
              <Button {...labelButton(collapse)} aria-label={t("待办旗标")}>
                <TaskFlagIcon state={state} className="size-4" />
                <Label collapse={collapse}>{t("待办旗标")}</Label>
              </Button>
            </DropdownMenuTrigger>
          </TooltipTrigger>
          <TooltipContent>
            {t("待办旗标")}
            {shortcut && <Kbd>{shortcut}</Kbd>}
          </TooltipContent>
        </Tooltip>
      )}
      <DropdownMenuContent align="start" className="w-56">
        <TaskFlagItems state={state} onSet={onSet} Item={DropdownMenuItem} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** 旗标菜单项, 下拉菜单与右键菜单共用 (Item 是各自的菜单项组件)。 */
export function TaskFlagItems({
  state,
  onSet,
  Item,
}: {
  state: TaskFlagState | null;
  onSet: (state: TaskFlagState) => void;
  Item: React.ComponentType<{ onSelect?: (e: Event) => void; children?: React.ReactNode }>;
}) {
  useI18n();
  return (
    <>
      {state !== "flagged" && (
        <Item onSelect={() => onSet("flagged")}>
          <TaskFlagIcon state="flagged" className="size-4" />
          {t("标记为待办")}
        </Item>
      )}
      {state !== "completed" && (
        <Item onSelect={() => onSet("completed")}>
          <TaskFlagIcon state="completed" className="size-4" />
          {t("标记为已完成")}
        </Item>
      )}
      {state !== "none" && (
        <Item onSelect={() => onSet("none")}>
          <FlagOff className="size-4" />
          {t("清除旗标")}
        </Item>
      )}
    </>
  );
}

/**
 * 带文字时是普通按钮, 文字收起后 (或本来就没有文字) 是方形图标按钮。
 * 只过渡颜色: Button 默认的 transition-all 会让宽度和内边距慢慢变, useToolbarLabels 当场量到的还是旧宽度, 结果多收或少收文字, 在临界宽度来回跳。
 */
function labelButton(collapse: number | undefined) {
  return collapse === undefined
    ? ({ variant: "ghost", size: "icon", className: "size-8 shrink-0" } as const)
    : ({
        variant: "ghost",
        size: "sm",
        className: "h-8 shrink-0 transition-colors has-data-collapsed:w-8 has-data-collapsed:px-0",
      } as const);
}

/** 按钮文字; collapse 为空时不显示。 */
function Label({ collapse, children }: { collapse?: number; children: React.ReactNode }) {
  if (collapse === undefined) return null;
  return (
    <span data-collapse-order={collapse} className="data-collapsed:hidden">
      {children}
    </span>
  );
}

function Divider() {
  useI18n();
  return <div className="bg-border mx-1 h-5 w-px shrink-0" />;
}

function Kbd({ children }: { children: React.ReactNode }) {
  useI18n();
  return <span className="text-muted-foreground ml-auto font-mono text-xs">{children}</span>;
}
