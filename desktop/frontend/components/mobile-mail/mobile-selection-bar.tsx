"use client";

import { Archive, Download, Ellipsis, FolderInput, Link as LinkIcon, Mail, MailOpen, MessagesSquare, Paperclip, Pin, PinOff, ShieldAlert, ShieldCheck, Star, StarOff, Tag, Trash2 } from "lucide-react";

import { copyLink, emailLink, type EmailMenuActions } from "@/components/email-context-menu";
import { LabelItems, TaskFlagItems } from "@/components/email-toolbar";
import { useI18n } from "@/components/locale-provider";
import { ActionBar, ActionButton } from "@/components/mobile-mail/bar";
import { MoveTargetItems, moveTargets } from "@/components/mobile-mail/move-targets";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { EmailSummary, Mailbox } from "@/lib/api";
import { useImmersive } from "@/lib/immersive";
import { t } from "@/lib/i18n";
import { useMessageMarks } from "@/lib/message-tags";

interface Props {
  keys: string[];
  /** 勾选的行 (会话行是代表那封), 与 keys 对应。 */
  emails: EmailSummary[];
  /** 勾选里有未读 (会话行看整个会话)。 */
  unread: boolean;
  currentKind: string;
  /** 「移动到」的目标文件夹; 勾选跨账号时没有共同的目标, 为空。 */
  accountId: string;
  mailboxes: Mailbox[];
  mailboxId: string;
  knownLabels: string[];
  actions: EmailMenuActions & { flag: (keys: string[], flagged: boolean) => void };
  onDone: () => void;
}

/** 多选时的贴底操作栏。只选了一封时「更多」里另有固定、标签与复制链接 (桌面在右键菜单里)。 */
export function MobileSelectionBar({
  keys, emails, unread, currentKind, accountId, mailboxes, mailboxId, knownLabels, actions, onDone,
}: Props) {
  useI18n();
  useImmersive(true);
  const marks = useMessageMarks();
  const none = keys.length === 0;
  const one = emails.length === 1 ? emails[0] : null;
  const inJunk = currentKind === "junk";
  const spam = !["sent", "drafts", "scheduled"].includes(currentKind);
  const allFlagged = emails.length > 0 && emails.every((e) => e.isFlagged);
  const targets = accountId ? moveTargets(mailboxes, mailboxId) : [];
  const run = (fn: () => void) => () => {
    fn();
    onDone();
  };
  return (
    <ActionBar label={t("批量操作")}>
      <ActionButton
        icon={unread || none ? MailOpen : Mail}
        label={unread || none ? t("已读") : t("未读")}
        aria-label={unread || none ? t("标为已读") : t("标为未读")}
        disabled={none}
        onClick={run(() => actions.markRead(keys, unread))}
      />
      <ActionButton icon={Archive} label={t("归档")} disabled={none || currentKind === "archive"} onClick={run(() => actions.archive(keys))} />
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <ActionButton icon={FolderInput} label={t("移动")} disabled={none || targets.length === 0} />
        </DropdownMenuTrigger>
        <DropdownMenuContent>
          <MoveTargetItems targets={targets} onMove={(box) => run(() => actions.move(keys, accountId, box))()} />
        </DropdownMenuContent>
      </DropdownMenu>
      <ActionButton icon={Trash2} label={t("删除")} disabled={none} onClick={run(() => actions.trash(keys))} />
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <ActionButton icon={Ellipsis} label={t("更多")} disabled={none} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {marks.taskFlags ? (
            <DropdownMenuSub>
              <DropdownMenuSubTrigger>
                <Star />
                {t("待办旗标")}
              </DropdownMenuSubTrigger>
              <DropdownMenuSubContent>
                <TaskFlagItems state={null} onSet={(s) => run(() => actions.taskFlag(keys, s))()} Item={DropdownMenuItem} />
              </DropdownMenuSubContent>
            </DropdownMenuSub>
          ) : (
            <DropdownMenuItem onSelect={run(() => actions.flag(keys, !allFlagged))}>
              {allFlagged ? <StarOff /> : <Star />}
              {allFlagged ? t("取消星标") : t("加星标")}
            </DropdownMenuItem>
          )}
          {one && (
            <>
              <DropdownMenuItem onSelect={run(() => actions.togglePin(one))}>
                {one.isPinned ? <PinOff /> : <Pin />}
                {one.isPinned ? t("取消固定") : t("固定")}
              </DropdownMenuItem>
              <DropdownMenuSub>
                <DropdownMenuSubTrigger>
                  <Tag />
                  {t("标签")}
                </DropdownMenuSubTrigger>
                <DropdownMenuSubContent>
                  <LabelItems current={one.labels ?? []} known={knownLabels} onSet={(label, set) => actions.setLabel(keys, label, set)} />
                </DropdownMenuSubContent>
              </DropdownMenuSub>
            </>
          )}
          {spam && (
            <DropdownMenuItem onSelect={run(() => actions.junk(keys, !inJunk))}>
              {inJunk ? <ShieldCheck /> : <ShieldAlert />}
              {inJunk ? t("不是垃圾邮件") : t("标记为垃圾邮件")}
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={run(() => actions.forwardAsAttachments(keys))}>
            <Paperclip />
            {t("作为附件转发")}
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={run(() => actions.exportEmails(keys))}>
            <Download />
            {one && (one.threadCount ?? 0) < 2 ? t("导出为 .eml") : t("导出为 .zip")}
          </DropdownMenuItem>
          {one && (
            <DropdownMenuItem onSelect={run(() => void copyLink(emailLink("email", one.accountId, one.id)))}>
              <LinkIcon />
              {t("复制邮件链接")}
            </DropdownMenuItem>
          )}
          {one?.threadId && (
            <DropdownMenuItem onSelect={run(() => void copyLink(emailLink("thread", one.accountId, one.threadId)))}>
              <MessagesSquare />
              {t("复制会话链接")}
            </DropdownMenuItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </ActionBar>
  );
}
