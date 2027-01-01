"use client";

import { useI18n } from "@/components/locale-provider";
import { mailboxIcon, mailboxLabel, mailboxTreeOrder } from "@/components/mailbox-tree";
import { DropdownMenuItem, DropdownMenuLabel } from "@/components/ui/dropdown-menu";
import type { Mailbox } from "@/lib/api";
import { t } from "@/lib/i18n";

/** 能移过去的文件夹: 去掉所在的那个与草稿、定时发送, 按侧栏的树形顺序。 */
export function moveTargets(mailboxes: Mailbox[], currentId: string) {
  return mailboxTreeOrder(mailboxes).filter((m) => m.id !== currentId && m.kind !== "drafts" && m.kind !== "scheduled");
}

export function MoveTargetItems({
  targets,
  onMove,
}: {
  targets: ReturnType<typeof moveTargets>;
  onMove: (mailboxId: string) => void;
}) {
  useI18n();
  return (
    <>
      <DropdownMenuLabel>{t("移动到")}</DropdownMenuLabel>
      {targets.map((m) => {
        const Icon = mailboxIcon(m.kind);
        return (
          <DropdownMenuItem key={m.id} onSelect={() => onMove(m.id)}>
            {m.depth > 0 && <span aria-hidden style={{ width: m.depth * 16 }} />}
            <Icon />
            <span className="truncate">{mailboxLabel(m)}</span>
          </DropdownMenuItem>
        );
      })}
    </>
  );
}
