"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";

import { ComposePane, type ComposeDraft } from "@/components/compose/compose-pane";
import { EmailView } from "@/components/email-view";
import type { ToolbarActions } from "@/components/email-toolbar";
import {
  draftFromEmail,
  findOriginal,
  findReplyDraft,
  forwardAsAttachmentDraft,
  forwardDraft,
  replyDraft,
} from "@/components/mail-shell";
import { SourceDialog } from "@/components/source-dialog";
import { Events, api, errorMessage, onEvent, type EmailDetail, type Mailbox } from "@/lib/api";
import { MessageMarksContext, nextTaskFlag, taskFlagState, useMessageMarksState } from "@/lib/message-tags";
import {
  CLOSE_REQUESTED_EVENT,
  WINDOW_CLOSE_EVENT,
  announceMailChanged,
  answerDraftFocus,
  claimDraft,
  releaseDraft,
  takeDraftHandoff,
  type PopoutParams,
} from "@/lib/popout";
import { printEmail } from "@/lib/print";
import { shortcutActionOf } from "@/lib/shortcuts";
import { useAppearance } from "@/lib/theme";
import { CloseWindow } from "@/wailsjs/go/main/App";
import { WindowShow } from "@/wailsjs/runtime/runtime";

type Mode =
  | { kind: "loading" }
  | { kind: "error"; message: string }
  | { kind: "message"; emailId: string }
  | { kind: "compose"; draft: ComposeDraft; key: number };

/**
 * 弹出窗口 (lib/popout.ts): 单独阅读一封邮件, 或单独写一封信, 同 Outlook 双击邮件、写信时「在新窗口中打开」。
 * 阅读窗口里回复、转发就在这个窗口里写; 删除、归档、移动后窗口关闭, 写信窗口发送或关闭后关闭。
 * 改动经 BroadcastChannel 告诉主窗口重新加载列表。
 */
export function PopoutWindow({ params }: { params: PopoutParams }) {
  useI18n();
  const marks = useMessageMarksState();
  const { bodyMode, bodyAppearance, setBodyAppearance } = useAppearance();
  const accountId = params.accountId;
  const [mode, setMode] = useState<Mode>(
    params.kind === "message" ? { kind: "message", emailId: params.emailId } : { kind: "loading" },
  );
  const composeKey = useRef(0);
  const leaveDraft = useRef<(() => Promise<boolean>) | null>(null);
  const [mailboxes, setMailboxes] = useState<Mailbox[]>([]);
  const [labels, setLabels] = useState<string[]>([]);
  const [revision, setRevision] = useState(0);
  const [shown, setShown] = useState<EmailDetail | null>(null);
  const [sourceTarget, setSourceTarget] = useState<{ accountId: string; emailId: string } | null>(null);

  const compose = useCallback((draft: ComposeDraft) => {
    setMode({ kind: "compose", draft, key: ++composeKey.current });
  }, []);

  /** 关窗口。写信时先存草稿 (存不上时 ComposePane 会问是否仍要离开)。 */
  const closing = useRef(false);
  const closeWindow = useCallback(async () => {
    if (closing.current) return;
    closing.current = true;
    try {
      if (leaveDraft.current && !(await leaveDraft.current())) return;
      if (mode.kind === "compose") announceMailChanged(accountId);
      await CloseWindow();
    } finally {
      closing.current = false;
    }
  }, [mode.kind, accountId]);

  // 界面自绘的关闭按钮与系统的关闭 (Alt+F4、任务栏) 都先走 closeWindow。
  useEffect(() => {
    const onClose = (e: Event) => {
      if (mode.kind !== "compose") return;
      e.preventDefault();
      void closeWindow();
    };
    window.addEventListener(WINDOW_CLOSE_EVENT, onClose);
    const off = onEvent(CLOSE_REQUESTED_EVENT, (label: string) => {
      if (label === params.label) void closeWindow();
    });
    return () => {
      window.removeEventListener(WINDOW_CLOSE_EVENT, onClose);
      off();
    };
  }, [mode.kind, closeWindow, params.label]);

  // 登记这个窗口正在写的草稿: 主窗口再点开同一封时请这个窗口露面, 不在写信面板里再开一份。
  // 草稿每次保存都换 id, 由 ComposePane 的 onDraftId 跟着更新; 窗口关掉 (含被系统直接关掉) 时撤销。
  const openDraftId = mode.kind === "compose" ? (mode.draft.draftId ?? "") : "";
  const openDraftAccount = mode.kind === "compose" ? (mode.draft.accountId ?? accountId) : accountId;
  useEffect(() => {
    if (mode.kind !== "compose") return;
    claimDraft(params.label, openDraftAccount, openDraftId);
    const off = answerDraftFocus(params.label, WindowShow);
    const release = () => releaseDraft(params.label);
    window.addEventListener("pagehide", release);
    return () => {
      off();
      window.removeEventListener("pagehide", release);
      release();
    };
    // mode.key: 同一个窗口里换了一封 (阅读窗口里回复) 时重新登记。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode.kind, mode.kind === "compose" ? mode.key : 0, params.label]);

  // 文件夹 (移动到、所在文件夹的类别) 与标签。
  useEffect(() => {
    const load = () => {
      api.listMailboxes(accountId).then((list) => setMailboxes(list ?? [])).catch(() => {});
      api.listLabels(accountId).then((list) => setLabels(list ?? [])).catch(() => {});
    };
    load();
    return onEvent(Events.mailChanged, (changed: string) => {
      if (changed !== accountId) return;
      load();
      setRevision((r) => r + 1);
    });
  }, [accountId]);

  // 续编草稿: 读出草稿 (没有 id 时是空白的新邮件)。
  useEffect(() => {
    if (params.kind !== "draft") return;
    let cancelled = false;
    (async () => {
      if (!params.emailId) return compose({ to: "", cc: "", subject: "", html: "", accountId });
      let email = await api.getEmail(accountId, params.emailId);
      if (!email.bodyFetched) email = await api.fetchBody(accountId, params.emailId);
      if (!email.bodyFetched) throw new Error(t("草稿正文没能读取"));
      let draft = draftFromEmail(email, accountId);
      const handoff = takeDraftHandoff(accountId, params.emailId);
      if (handoff) draft = { ...draft, ...handoff };
      else {
        const ref = await findOriginal(email).catch(() => null);
        if (ref) draft = { ...draft, replyTo: ref };
      }
      if (!cancelled) compose(draft);
    })().catch((err) => !cancelled && setMode({ kind: "error", message: errorMessage(err) }));
    return () => {
      cancelled = true;
    };
  }, [params.kind, params.emailId, accountId, compose]);

  const currentKind =
    (shown && mailboxes.find((m) => shown.mailboxIds?.includes(m.id) && m.kind)?.kind) || "";

  /**
   * 改了邮件: 告诉主窗口; 邮件离开了这个文件夹 (删除、移动……) 时关窗口, 否则重新读一遍 (星标、标签)。
   * 已读、未读不重读, 同主窗口: 否则打开未读邮件时正文会闪一下。
   */
  const run = useCallback(
    async (job: () => Promise<unknown>, opts: { close?: boolean; reload?: boolean } = {}) => {
      try {
        await job();
        announceMailChanged(accountId);
        if (opts.close) return void (await CloseWindow());
        if (opts.reload !== false) setRevision((r) => r + 1);
      } catch (err) {
        toast.error(errorMessage(err));
      }
    },
    [accountId],
  );

  const startReply = useCallback(
    async (email: EmailDetail, all: boolean) => {
      // 已经有一封回复这封邮件的草稿时接着写那封, 同主窗口。
      const existing = await findReplyDraft(email, mailboxes).catch(() => null);
      if (existing) {
        compose({
          ...draftFromEmail(existing, accountId),
          references: [email.inReplyTo, email.messageId].filter(Boolean) as string[],
          replyTo: { accountId, emailId: email.id },
        });
        toast(t("继续编辑未发送的回复"));
      } else {
        compose(replyDraft(accountId, email, all));
      }
      if (email.isUnread) void run(() => api.markRead(accountId, [email.id], true), { reload: false });
    },
    [mailboxes, accountId, compose, run],
  );

  const trash = useCallback(
    (email: EmailDetail, permanent: boolean) => {
      if (permanent || currentKind === "trash") {
        if (!window.confirm(t("彻底删除{0}？此操作无法撤销。", t("这封邮件")))) return;
        void run(() => api.deleteEmails(accountId, [email.id]), { close: true });
        return;
      }
      void run(() => api.trashEmails(accountId, [email.id]), { close: true });
    },
    [currentKind, accountId, run],
  );

  const toggleFlag = useCallback(
    (email: EmailDetail) =>
      run(() =>
        marks.taskFlags
          ? api.setTaskFlag(accountId, [email.id], nextTaskFlag(taskFlagState(email)))
          : api.markFlagged(accountId, [email.id], !email.isFlagged),
      ),
    [marks.taskFlags, accountId, run],
  );

  const actionsFor = useCallback(
    (email: EmailDetail): ToolbarActions => ({
      reply: () => void startReply(email, false),
      replyAll: () => void startReply(email, true),
      forward: () => compose(forwardDraft(email, accountId)),
      forwardAsAttachment: () => compose(forwardAsAttachmentDraft(email, accountId)),
      archive: () => void run(() => api.archiveEmails(accountId, [email.id]), { close: true }),
      trash: () => trash(email, false),
      move: (target) => void run(() => api.moveEmails(accountId, [email.id], target), { close: true }),
      setLabel: (label, set) => void run(() => api.setLabel(accountId, [email.id], label, set)),
      junk: (junk) => void run(() => api.markJunk(accountId, [email.id], junk), { close: true }),
      markUnread: () => void run(() => api.markRead(accountId, [email.id], false), { reload: false }),
      toggleFlag: () => void toggleFlag(email),
      taskFlag: (state) => void run(() => api.setTaskFlag(accountId, [email.id], state)),
      print: () => printEmail(email, false),
      viewSource: () => setSourceTarget({ accountId, emailId: email.id }),
      exportEml: async () => {
        try {
          const path = await api.exportEmail(accountId, email.id);
          if (path) toast.success(t("已导出到 {0}", path));
        } catch (err) {
          toast.error(errorMessage(err));
        }
      },
      toggleBodyLight: () => setBodyAppearance(bodyAppearance === "light" ? "follow" : "light"),
      // 导入、键盘快捷键一览、全屏阅读、在新窗口中打开: 只在主窗口里有。
    }),
    [accountId, startReply, compose, run, trash, toggleFlag, bodyAppearance, setBodyAppearance],
  );

  // 阅读窗口的键盘: Esc 关窗口 (同 Outlook), 回复、删除等沿用主窗口的快捷键。
  useEffect(() => {
    if (mode.kind !== "message") return;
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target?.closest("input, textarea, select, [contenteditable=true], [role=dialog], [role=alertdialog], [role=menu]")) return;
      if (e.key === "Escape" && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) {
        e.preventDefault();
        void closeWindow();
        return;
      }
      if (!shown) return;
      const actions = actionsFor(shown);
      const run: Partial<Record<NonNullable<ReturnType<typeof shortcutActionOf>>, () => void>> = {
        reply: actions.reply,
        replyAll: actions.replyAll,
        forward: actions.forward,
        archive: actions.archive,
        trash: actions.trash,
        trashForever: () => trash(shown, true),
        toggleFlag: actions.toggleFlag,
        markUnread: actions.markUnread,
        junk: () => actions.junk(currentKind !== "junk"),
      };
      const action = shortcutActionOf(e);
      const fn = action ? run[action] : undefined;
      if (!fn) return;
      e.preventDefault();
      fn();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [mode.kind, shown, actionsFor, trash, currentKind, closeWindow]);

  let body: React.ReactNode;
  if (mode.kind === "loading") {
    body = (
      <div className="text-muted-foreground flex h-full items-center justify-center gap-2 text-sm">
        <Loader2 className="size-4 animate-spin" />
        {t("载入中…")}
      </div>
    );
  } else if (mode.kind === "error") {
    body = (
      <div className="flex h-full items-center justify-center p-6">
        <p className="text-muted-foreground max-w-sm text-center text-sm">{mode.message}</p>
      </div>
    );
  } else if (mode.kind === "message") {
    body = (
      <EmailView
        key={mode.emailId}
        accountId={accountId}
        emailId={mode.emailId}
        mailboxes={mailboxes}
        currentKind={currentKind}
        labels={labels}
        focusMode={false}
        bodyMode={bodyMode}
        bodyAlwaysLight={bodyAppearance === "light"}
        actions={actionsFor}
        onLoaded={setShown}
        revision={revision}
        onOpenEmail={(id) => setMode({ kind: "message", emailId: id })}
        onMarkRead={(id) => void run(() => api.markRead(accountId, [id], true), { reload: false })}
        active
      />
    );
  } else {
    body = (
      <ComposePane
        key={mode.key}
        accountId={mode.draft.accountId ?? accountId}
        draft={mode.draft}
        leaveRef={leaveDraft}
        onClose={() => {
          announceMailChanged(accountId);
          void CloseWindow();
        }}
        onSent={() => announceMailChanged(accountId)}
        onDraftId={(acc, id) => claimDraft(params.label, acc, id)}
      />
    );
  }

  return (
    <MessageMarksContext.Provider value={marks}>
      <div className="bg-background h-full">{body}</div>
      <SourceDialog target={sourceTarget} onClose={() => setSourceTarget(null)} />
    </MessageMarksContext.Provider>
  );
}
