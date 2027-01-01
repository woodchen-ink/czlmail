"use client";

import { useState } from "react";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import { formatKey, useShortcuts, type ShortcutAction } from "@/lib/shortcuts";
import { MoveTargetItems, moveTargets } from "@/components/mobile-mail/move-targets";
import { MAIL_TOOLBAR_ROW } from "@/lib/mail-toolbar-layout";
import { cn } from "@/lib/utils";
import { overflowedActions, useToolbarLabels } from "@/lib/use-toolbar-labels";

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
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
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

/**
 * 只剩图标还放不下时收进「更多」的按钮, 按数组顺序先后收起 (前面的先收)。回复、删除与「更多」一直在。
 */
const OVERFLOW = ["print", "window", "unread", "junk", "replyAll", "flag", "label", "focus", "move", "forward", "archive"] as const;
export type OverflowId = (typeof OVERFLOW)[number];

/** 桌面与平板的邮件工具条。手机上另有一套 (components/mobile-mail/mobile-reader.tsx), 「更多」里的条目共用 ToolbarMenuItems。 */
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
  // 阅读栏放不下全部文字时按重要性从低到高一个个收起文字, 只留图标 (名称在提示里)。
  // collapse 是收起的先后: 标为未读最先, 回复最后。只剩图标还放不下时, overflow 的按钮再收进「更多」。
  const ref = useToolbarLabels(`${locale}|${taskFlags}|${inJunk}|${!!actions.openInWindow}|${!!actions.toggleFocus}`);
  // 哪些按钮被收起只记在 DOM 上 (见 useToolbarLabels), 打开菜单时读一次。
  const [overflowed, setOverflowed] = useState<ReadonlySet<string>>(new Set());
  const inMenu = (id: OverflowId) => overflowed.has(id);

  return (
    <div ref={ref} className={`${MAIL_TOOLBAR_ROW} gap-0.5 overflow-x-auto px-2 [scrollbar-width:none]`}>
      <Action icon={Reply} label={t("回复")} shortcut={hint("reply")} onClick={actions.reply} collapse={8} />
      <Action icon={ReplyAll} label={t("全部回复")} shortcut={hint("replyAll")} onClick={actions.replyAll} overflow="replyAll" />
      <Action icon={Forward} label={t("转发")} shortcut={hint("forward")} onClick={actions.forward} collapse={5} overflow="forward" />

      <Divider />

      <Action icon={Archive} label={t("归档")} shortcut={hint("archive")} onClick={actions.archive} collapse={6} overflow="archive" />
      <Action icon={Trash2} label={t("删除")} shortcut={hint("trash")} onClick={actions.trash} collapse={7} />
      <MoveMenu mailboxes={mailboxes} onMove={actions.move} collapse={4} overflow="move" />
      <LabelMenu current={email.labels ?? []} known={labels} onSet={actions.setLabel} collapse={3} overflow="label" />
      {taskFlags && <TaskFlagMenu state={taskFlagState(email)} onSet={actions.taskFlag} shortcut={hint("toggleFlag")} collapse={2} overflow="flag" />}
      {inJunk ? (
        <Action icon={ShieldCheck} label={t("不是垃圾邮件")} onClick={() => actions.junk(false)} collapse={1} overflow="junk" />
      ) : (
        <Action icon={ShieldAlert} label={t("垃圾邮件")} shortcut={hint("junk")} onClick={() => actions.junk(true)} collapse={1} overflow="junk" />
      )}
      <Action icon={Mail} label={t("标为未读")} shortcut={hint("markUnread")} onClick={actions.markUnread} collapse={0} overflow="unread" />

      <div className="min-w-2 flex-1" />

      {actions.openInWindow && (
        <Action icon={SquareArrowOutUpRight} label={t("在新窗口中打开")} onClick={actions.openInWindow} overflow="window" />
      )}
      <Action icon={Printer} label={t("打印")} onClick={actions.print} overflow="print" />
      {actions.toggleFocus && (
        <Action
          icon={focusMode ? Shrink : Expand}
          label={focusMode ? t("退出全屏阅读") : t("全屏阅读")}
          shortcut={focusMode ? "Esc" : undefined}
          onClick={actions.toggleFocus}
          overflow="focus"
        />
      )}

      <DropdownMenu onOpenChange={(open) => open && setOverflowed(overflowedActions(ref.current))}>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon" className="size-8 shrink-0" aria-label={t("更多操作")}>
            <MoreVertical className="size-4" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-52">
          <ToolbarMenuItems
            email={email}
            mailboxes={mailboxes}
            labels={labels}
            inJunk={inJunk}
            focusMode={focusMode}
            bodyAlwaysLight={bodyAlwaysLight}
            actions={actions}
            inMenu={inMenu}
          />
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

/** 「更多」里的条目: inMenu 为真的是工具条上没放下的, 其余总在菜单里。 */
export function ToolbarMenuItems({
  email,
  mailboxes,
  labels,
  inJunk,
  focusMode = false,
  bodyAlwaysLight,
  actions,
  inMenu,
  mobile,
}: {
  email: EmailDetail;
  mailboxes: Mailbox[];
  labels: string[];
  inJunk: boolean;
  focusMode?: boolean;
  bodyAlwaysLight: boolean;
  actions: ToolbarActions;
  inMenu: (id: OverflowId) => boolean;
  /** 手机阅读页: 星标在顶栏, 不列导入与快捷键; mailboxId 是所在的文件夹, 不出现在「移动」里。 */
  mobile?: { mailboxId: string };
}) {
  useI18n();
  const { taskFlags } = useMessageMarks();
  const anyInMenu = OVERFLOW.some(inMenu);
  return (
    <>
      {inMenu("replyAll") && (
        <DropdownMenuItem onSelect={actions.replyAll}>
          <ReplyAll className="size-4" />
          {t("全部回复")}
        </DropdownMenuItem>
      )}
      {inMenu("forward") && (
        <DropdownMenuItem onSelect={actions.forward}>
          <Forward className="size-4" />
          {t("转发")}
        </DropdownMenuItem>
      )}
      {inMenu("archive") && (
        <DropdownMenuItem onSelect={actions.archive}>
          <Archive className="size-4" />
          {t("归档")}
        </DropdownMenuItem>
      )}
      {inMenu("move") && (
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>
            <FolderInput className="size-4" />
            {t("移动")}
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="max-h-80 w-52 overflow-y-auto">
            {mobile ? <MoveTargetItems targets={moveTargets(mailboxes, mobile.mailboxId)} onMove={actions.move} /> : <MoveItems mailboxes={mailboxes} onMove={actions.move} />}
          </DropdownMenuSubContent>
        </DropdownMenuSub>
      )}
      {inMenu("label") && (
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>
            <Tag className="size-4" />
            {t("标签")}
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="w-56">
            <LabelItems current={email.labels ?? []} known={labels} onSet={actions.setLabel} />
          </DropdownMenuSubContent>
        </DropdownMenuSub>
      )}
      {inMenu("flag") && (
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>
            <Star className="size-4" />
            {t("待办旗标")}
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="w-56">
            <TaskFlagItems state={taskFlagState(email)} onSet={actions.taskFlag} Item={DropdownMenuItem} />
          </DropdownMenuSubContent>
        </DropdownMenuSub>
      )}
      {inMenu("junk") && (
        <DropdownMenuItem onSelect={() => actions.junk(!inJunk)}>
          {inJunk ? <ShieldCheck className="size-4" /> : <ShieldAlert className="size-4" />}
          {inJunk ? t("不是垃圾邮件") : t("垃圾邮件")}
        </DropdownMenuItem>
      )}
      {inMenu("unread") && (
        <DropdownMenuItem onSelect={actions.markUnread}>
          <Mail className="size-4" />
          {t("标为未读")}
        </DropdownMenuItem>
      )}
      {inMenu("window") && (
        <DropdownMenuItem onSelect={actions.openInWindow}>
          <SquareArrowOutUpRight className="size-4" />
          {t("在新窗口中打开")}
        </DropdownMenuItem>
      )}
      {inMenu("print") && (
        <DropdownMenuItem onSelect={actions.print}>
          <Printer className="size-4" />
          {t("打印")}
        </DropdownMenuItem>
      )}
      {inMenu("focus") && (
        <DropdownMenuItem onSelect={actions.toggleFocus}>
          {focusMode ? <Shrink className="size-4" /> : <Expand className="size-4" />}
          {focusMode ? t("退出全屏阅读") : t("全屏阅读")}
        </DropdownMenuItem>
      )}
      {anyInMenu && <DropdownMenuSeparator />}
      {!taskFlags && !mobile && (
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
      {actions.importEml && !mobile && (
        <DropdownMenuItem onSelect={actions.importEml}>
          <Upload className="size-4" />
          {t("导入 .eml 或 .zip")}</DropdownMenuItem>
      )}
      {actions.showShortcuts && !mobile && (
        <>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={actions.showShortcuts}>
            <Keyboard className="size-4" />
            {t("键盘快捷键")}<Kbd>?</Kbd>
          </DropdownMenuItem>
        </>
      )}
    </>
  );
}

function Action({
  icon: Icon,
  label,
  shortcut,
  onClick,
  collapse,
  overflow,
}: {
  icon: typeof Reply;
  label: string;
  shortcut?: string;
  onClick: () => void;
  /** 有它时按钮带文字, 放不下时按这个序号收起 (见 useToolbarLabels); 没有时只有图标。 */
  collapse?: number;
  /** 只剩图标还放不下时收进「更多」 (见 OVERFLOW)。 */
  overflow?: OverflowId;
}) {
  useI18n();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button {...labelButton(collapse, overflow)} onClick={onClick}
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
  overflow,
}: {
  mailboxes: Mailbox[];
  onMove: (id: string) => void;
  collapse?: number;
  overflow?: OverflowId;
}) {
  useI18n();
  return (
    <DropdownMenu>
      <Tooltip>
        <TooltipTrigger asChild>
          <DropdownMenuTrigger asChild>
            <Button {...labelButton(collapse, overflow)} aria-label={t("移动")}>
              <FolderInput className="size-4" />
              <Label collapse={collapse}>{t("移动")}</Label>
            </Button>
          </DropdownMenuTrigger>
        </TooltipTrigger>
        <TooltipContent>{t("移动到文件夹")}</TooltipContent>
      </Tooltip>
      <DropdownMenuContent align="start" className="max-h-80 w-52 overflow-y-auto">
        <MoveItems mailboxes={mailboxes} onMove={onMove} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function MoveItems({ mailboxes, onMove }: { mailboxes: Mailbox[]; onMove: (id: string) => void }) {
  useI18n();
  return (
    <>
      <DropdownMenuLabel>{t("移动到")}</DropdownMenuLabel>
      {mailboxes.map((m) => (
        <DropdownMenuItem key={m.id} onSelect={() => onMove(m.id)}>
          {m.name}
        </DropdownMenuItem>
      ))}
    </>
  );
}

/** 标签菜单: 勾选打上或去掉, 底部输入名字新建。阅读栏里点标签也打开它 (children 作为触发按钮)。 */
export function LabelMenu({
  current,
  known,
  onSet,
  collapse,
  overflow,
  children,
}: {
  current: string[];
  known: string[];
  onSet: (label: string, set: boolean) => void;
  collapse?: number;
  overflow?: OverflowId;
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
              <Button {...labelButton(collapse, overflow)} aria-label={t("标签")}>
                <Tag className="size-4" />
                <Label collapse={collapse}>{t("标签")}</Label>
              </Button>
            </DropdownMenuTrigger>
          </TooltipTrigger>
          <TooltipContent>{t("标签")}</TooltipContent>
        </Tooltip>
      )}
      <DropdownMenuContent align="start" className="w-56">
        <LabelItems current={current} known={known} onSet={onSet} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function LabelItems({
  current,
  known,
  onSet,
}: {
  current: string[];
  known: string[];
  onSet: (label: string, set: boolean) => void;
}) {
  useI18n();
  const marks = useMessageMarks();
  const options = tagOptions(marks, current, known);
  return (
    <>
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
    </>
  );
}

/** 待办旗标菜单 (同 Outlook 的「后续标志」, 不带日期)。 */
export function TaskFlagMenu({
  state,
  onSet,
  shortcut,
  collapse,
  overflow,
  children,
}: {
  state: TaskFlagState;
  onSet: (state: TaskFlagState) => void;
  shortcut?: string;
  collapse?: number;
  overflow?: OverflowId;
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
              <Button {...labelButton(collapse, overflow)} aria-label={t("待办旗标")}>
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
function labelButton(collapse: number | undefined, overflow: OverflowId | undefined) {
  const hide = "data-overflowed:hidden";
  const mark = overflow && { "data-overflow-id": overflow, "data-overflow-order": OVERFLOW.indexOf(overflow) };
  return collapse === undefined
    ? ({ variant: "ghost", size: "icon", className: cn("size-8 shrink-0", hide), ...mark } as const)
    : ({
        variant: "ghost",
        size: "sm",
        className: cn("h-8 shrink-0 transition-colors has-data-collapsed:w-8 has-data-collapsed:px-0", hide),
        ...mark,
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
