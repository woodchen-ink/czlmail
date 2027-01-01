"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";
import { MobileNavButton, useMobilePaneNav } from "@/components/pane-layout";
import { MAIL_TOOLBAR_ROW } from "@/lib/mail-toolbar-layout";

import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, FileText, Forward, Languages, Loader2, Reply, ReplyAll, ShieldCheck, Sparkles, Undo2, X } from "lucide-react";
import { toast } from "sonner";

import { ScrollArea } from "@/components/ui/scroll-area";
import { MessageZoomControl, useMessageZoom } from "@/components/message-zoom";
import { Separator } from "@/components/ui/separator";
import { AddressChip } from "@/components/address-chip";
import { AttachmentList } from "@/components/attachment-list";
import { EmailBanners, UnsubscribeButton, useListHeaders } from "@/components/email-banners";
import { EmailBody } from "@/components/email-body";
import { MeetingCard } from "@/components/meeting-suggestion";
import { EmailDetails } from "@/components/email-details";
import { EmailToolbar, LabelMenu, TaskFlagMenu, ToolbarMenuItems, type ToolbarActions } from "@/components/email-toolbar";
import { MobileReaderActions, MobileReaderBar, MobileReaderSkeleton, MobileSenderRow, ThreadStrip } from "@/components/mobile-mail/mobile-reader";
import { MoveTargetItems, moveTargets } from "@/components/mobile-mail/move-targets";
import { OtpChip } from "@/components/email-chips";
import { SenderAvatar } from "@/components/sender-avatar";
import { TagChips, TaskFlagIcon } from "@/components/message-tags";
import { taskFlagState, useMessageMarks } from "@/lib/message-tags";
import { isSignaturePart, SignatureBadge } from "@/components/signature-badge";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import {
  api,
  blobUrl,
  errorMessage,
  runAI,
  type AIConfig,
  type Address,
  type EmailDetail,
  type EmailSummary,
  type Mailbox,
} from "@/lib/api";
import { cachedEmail, forgetCachedEmails, rememberEmail } from "@/lib/email-cache";
import { main } from "@/wailsjs/go/models";
import {
  batchSegments,
  extractSegments,
  parseNumberedTranslations,
  isAlreadyInLanguage,
} from "@/lib/translate-html";
import { htmlToText } from "@/lib/html";
import { displayAddress, fullDate } from "@/lib/format";
import { cn } from "@/lib/utils";
import { defaultTranslateLang } from "@/lib/ai-lang";

/** 正文的译文视图; html/text 是替换了文字之后的正文, 排版与样式保持原样。 */
interface TranslationView {
  subject: string;
  /** 带 data-czl-tr 标记的正文；译文经 postMessage 打进 iframe，这个字符串整轮翻译里都不变。 */
  html: string;
  text: string;
  /** 已翻译的片段，全量。 */
  translated: [number, string][];
  running: boolean;
  done: number;
  total: number;
}

/**
 * 最近显示着译文的邮件 (账号/邮件 id → 译文, 还在翻译的记 "running")。只在内存里:
 * 部分段落没译成的结果不落缓存, 换个位置重新挂载 (点回复后原邮件移到左侧) 也要原样接着显示。
 */
const shownTranslations = new Map<string, TranslationView | "running">();
const SHOWN_TRANSLATIONS_MAX = 50;

function rememberTranslation(key: string, view: TranslationView | null) {
  shownTranslations.delete(key);
  if (!view) return;
  shownTranslations.set(key, view.running ? "running" : view);
  if (shownTranslations.size > SHOWN_TRANSLATIONS_MAX) {
    shownTranslations.delete(shownTranslations.keys().next().value!);
  }
}

interface Props {
  accountId: string;
  emailId: string;
  mailboxes: Mailbox[];
  currentKind: string;
  labels: string[];
  focusMode: boolean;
  bodyMode: "light" | "dark";
  bodyAlwaysLight: boolean;
  /** 工具条操作；由外壳实现，因为多数操作要刷新列表或切换选中。 */
  actions: (email: EmailDetail) => ToolbarActions;
  /** 邮件加载完成后回传，供外壳的键盘快捷键使用。 */
  onLoaded: (email: EmailDetail | null) => void;
  /** 外壳在标签、星标等变化后递增，触发重新读取。 */
  revision: number;
  /** 打开同一会话里的另一封邮件。 */
  onOpenEmail?: (member: EmailSummary) => void;
  /** 自动标记已读。由外壳乐观更新列表后在后台提交, 不阻塞正文显示。 */
  onMarkRead: (id: string) => void;
  /** 邮件模块是否在前台; 切走时只是隐藏, 正文缩放快捷键要跟着停。 */
  active: boolean;
  /**
   * 写回复时对照用的原邮件 (盖在侧栏与列表上): 工具条换成一行标题与关闭按钮,
   * 回复、删除、移动这类操作不在这里做, 翻译、总结、附件照常可用。
   */
  reference?: { onClose: () => void };
  /**
   * 本地解析的 .eml (本机文件或邮件里的 .eml 附件): 不在任何邮箱里, 工具条只留回复、全部回复、转发与关闭。
   */
  file?: { name: string; onClose: () => void };
}

export function EmailView({
  accountId,
  emailId,
  mailboxes,
  currentKind,
  labels,
  focusMode,
  bodyMode,
  bodyAlwaysLight,
  actions,
  onLoaded,
  revision,
  onOpenEmail,
  onMarkRead,
  active,
  reference,
  file,
}: Props) {
  useI18n();
  // 手机 (一次一栏的布局里): 顶栏、操作栏与发件人一行用手机那套; 桌面的单独窗口拉窄时不算。
  const mobile = useMobilePaneNav() !== null;
  // 看过或预热过的邮件先用快照渲染 (lib/email-cache), 下面的加载照常重读并替换。
  const [snapshot] = useState(() => cachedEmail(accountId, emailId));
  const [email, setEmail] = useState<EmailDetail | null>(snapshot?.detail ?? null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  // 信任状态不取快照: 名单可能已变 (关了「信任通讯录联系人」、别的设备改了 Trusted Senders),
  // 用旧的「受信任」会在核实前就放行远程图片。快照记着受信任时, 正文等这次核实回来再画 (本机查询, 很快)。
  const [senderTrusted, setSenderTrusted] = useState(false);
  const [trustPending, setTrustPending] = useState(!!snapshot?.trusted);
  const [ai, setAI] = useState<AIConfig | null>(null);
  // 译文替换正文显示; null 表示显示原文。
  // 同一封邮件刚才在别处显示着译文 (阅读栏 → 写回复时的原邮件面板) 就接着显示, 不重新翻译。
  const shownKey = `${accountId}/${emailId}`;
  const [handedOver] = useState(() => shownTranslations.get(shownKey));
  const [translation, setTranslation] = useState<TranslationView | null>(
    handedOver && handedOver !== "running" ? handedOver : null,
  );
  useEffect(() => {
    rememberTranslation(shownKey, translation);
  }, [shownKey, translation]);
  const translateAbort = useRef<AbortController | null>(null);
  // AI 总结: 流式追加, 不落库 —— 关掉再点就是重新生成。
  const [summary, setSummary] = useState<null | { text: string; running: boolean }>(null);
  const summaryAbort = useRef<AbortController | null>(null);
  const [hasCachedTranslation, setHasCachedTranslation] = useState(false);
  // 译过的邮件打开时自动显示译文, 每次挂载只触发一次(点了「显示原文」后不再自动切回)。
  const autoTranslated = useRef(!!handedOver && handedOver !== "running");

  useEffect(() => {
    if (!ai?.enabled) return;
    api
      .getTranslation(accountId, emailId, ai.translateLang || defaultTranslateLang())
      .then((c) => setHasCachedTranslation(!!c))
      .catch(() => {});
  }, [accountId, emailId, ai]);

  useEffect(() => {
    // 交过来时还在翻译 (上一处翻到一半就卸载了, 请求随之取消): 在这里重新翻一遍。
    if (!(hasCachedTranslation || handedOver === "running") || !email?.bodyFetched || !ai?.hasKey || !ai.model) return;
    if (autoTranslated.current) return;
    autoTranslated.current = true;
    translate();
    // translate 每次渲染都是新函数, 这里只关心缓存与正文就绪的时机。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hasCachedTranslation, handedOver, email?.bodyFetched, ai]);

  const [own, setOwn] = useState<Set<string>>(new Set());
  // 详情面板每封邮件默认收起：记下展开的是哪一封，换邮件自然就收起了。
  const [detailsFor, setDetailsFor] = useState("");
  const showDetails = detailsFor === `${accountId}/${emailId}`;
  function toggleDetails() {
    setDetailsFor(showDetails ? "" : `${accountId}/${emailId}`);
  }

  // 正文手动缩放, 每封邮件单独, 换邮件回到 100%。
  const [zoom, stepZoom] = useMessageZoom(`${accountId}/${emailId}`);
  // 正文比阅读栏宽时阅读栏横向滚动(滚动条在底部始终可见), 平时不横向滚动。
  const [bodyWide, setBodyWide] = useState(false);

  // 自己的地址: 所有登录的登录名与发件身份 (#15), 收件人里显示成「我」、回执请求不对自己发的信显示。
  useEffect(() => {
    let cancelled = false;
    Promise.all([api.listIdentities(accountId).catch(() => []), api.ownAddresses().catch(() => [])]).then(([ids, all]) => {
      if (cancelled) return;
      setOwn(new Set([...(ids ?? []).map((i) => i.email.toLowerCase()), ...(all ?? [])]));
    });
    return () => {
      cancelled = true;
    };
  }, [accountId]);

  useEffect(() => {
    api
      .getAIConfig()
      .then(setAI)
      .catch(() => setAI(null));
    return () => {
      translateAbort.current?.abort();
      summaryAbort.current?.abort();
    };
  }, []);

  async function translate() {
    if (!email) return;
    translateAbort.current?.abort();
    const ctl = new AbortController();
    translateAbort.current = ctl;

    const seg = extractSegments(email.bodyHtml || "", email.bodyText || "");
    // 主题排在正文片段之前一起翻译; 没有文字的主题不送模型。
    const subject = (email.subject || "").trim();
    const hasSubject = /\p{L}/u.test(subject);
    const offset = hasSubject ? 1 : 0;
    const texts = hasSubject ? [subject, ...seg.texts] : seg.texts;
    if (texts.length === 0) {
      toast.info(t("没有需要翻译的文字"));
      return;
    }
    const lang = ai?.translateLang || defaultTranslateLang();
    const result: (string | undefined)[] = new Array(texts.length);

    // 译过的邮件直接用缓存。片段数对不上(正文重新取回后结构变了)时正文重新翻译。
    // 缓存格式 {subject, segments}; 旧版只存正文片段数组, 此时只补译主题。
    try {
      const cached = await api.getTranslation(accountId, emailId, lang);
      const parsed = cached ? JSON.parse(cached) : null;
      const segments = Array.isArray(parsed) ? parsed : parsed?.segments;
      if (Array.isArray(segments) && segments.length === seg.texts.length) {
        segments.forEach((t: string, i: number) => (result[offset + i] = t));
      }
      if (hasSubject && typeof parsed?.subject === "string" && parsed.subject) {
        result[0] = parsed.subject;
      }
    } catch {
      // 缓存损坏时忽略, 重新翻译。
    }
    if (ctl.signal.aborted) return;

    const pending = texts.map((_, i) => i).filter((i) => result[i] === undefined);
    const batches = batchSegments(pending.map((i) => texts[i])).map((b) => b.map((k) => pending[k]));
    // live 是还在生成、没定稿的片段: 这一批最后没通过校验时只丢掉它, 不污染 result。
    const live: (string | undefined)[] = new Array(texts.length);
    let completed = 0;
    let failed = 0;

    // HTML 正文只在开头渲染一次(每段文字包上 data-czl-tr 标记), 之后的译文经 postMessage
    // 打进 iframe 原地替换 —— 重新生成 srcDoc 会让整个文档连同图片一起重载, 流式翻译时就是一直在闪。
    // 纯文本正文没有可以挂标记的元素, 只能整篇重渲染, 所以它不参与流式更新。
    const marked = seg.isHtml ? seg.renderMarked(result.slice(offset)) : "";
    const show = (running: boolean) => {
      const merged = texts.map((_, i) => result[i] ?? live[i]);
      const body = merged.slice(offset);
      const translated: [number, string][] = [];
      body.forEach((t, i) => t !== undefined && translated.push([i, t]));
      setTranslation({
        subject: (hasSubject && merged[0]) || email.subject,
        html: marked,
        text: marked ? "" : seg.render(body),
        translated,
        running,
        done: pending.filter((i) => merged[i] !== undefined).length,
        total: pending.length,
      });
    };
    if (batches.length === 0) {
      show(false);
      return;
    }
    show(true);

    // 流式片段一个接一个地来, 而正文每次都是整篇重新渲染的 —— 不限流会闪。
    let timer: ReturnType<typeof setTimeout> | undefined;
    let lastShow = Date.now();
    const showSoon = () => {
      if (timer || ctl.signal.aborted) return;
      timer = setTimeout(
        () => {
          timer = undefined;
          lastShow = Date.now();
          if (!ctl.signal.aborted) show(true);
        },
        Math.max(0, 700 - (Date.now() - lastShow)),
      );
    };

    // 三批并行, 每批边收边写: 长邮件的译文逐段浮现, 不必等整封翻完。
    let next = 0;
    const worker = async () => {
      while (next < batches.length && !ctl.signal.aborted) {
        const batch = batches[next++];
        // 译文按编号对回片段, 回来多少用多少; 缺的编号再要一次(只送缺的那几段):
        // 同样的内容模型每次输出不同, 中转还会把同一个模型名分给不同上游, 重来一次多半就齐了。
        // 两次都没有的片段保留原文。
        let todo = batch;
        try {
          for (let attempt = 0; attempt < 2 && todo.length > 0 && !ctl.signal.aborted; attempt++) {
            const ask = todo;
            const output = await runAI(
              main.AIRequest.createFrom({
                kind: "translate_segments",
                accountId,
                emailId,
                text: JSON.stringify(ask.map((k) => texts[k])),
                language: "",
              }),
              (full) => {
                if (!seg.isHtml) return; // 纯文本只能整篇重渲染, 流式期间不动它
                const partial = parseNumberedTranslations(full, ask.length);
                let any = false;
                ask.forEach((k, n) => {
                  if (partial[n] !== undefined) {
                    live[k] = partial[n];
                    any = true;
                  }
                });
                if (any) showSoon();
              },
              ctl.signal,
            );
            const got = parseNumberedTranslations(output, ask.length);
            ask.forEach((k, n) => {
              if (got[n] !== undefined) result[k] = got[n];
            });
            todo = ask.filter((k) => result[k] === undefined);
            if (todo.length > 0) {
              console.warn(`[translate] ${todo.length}/${ask.length} 段没有按编号返回:`, output.slice(0, 500));
              todo.forEach((k) => (live[k] = undefined));
            }
          }
        } catch (err) {
          if ((err as Error).name === "AbortError") return;
          if (failed === 0) toast.error(errorMessage(err));
        }
        if (!ctl.signal.aborted) failed += todo.filter((k) => result[k] === undefined).length;
        batch.forEach((k) => (live[k] = undefined));
        completed++;
        if (!ctl.signal.aborted) show(completed < batches.length);
      }
    };
    await Promise.all([worker(), worker(), worker()]);
    clearTimeout(timer);
    if (ctl.signal.aborted) return;
    if (failed === pending.length && pending.length === texts.length) {
      setTranslation(null);
      toast.error(t("AI 没有按要求返回译文，翻译失败"));
      return;
    }
    if (failed > 0) {
      toast.warning(t("部分段落没有翻译成功，已保留原文"));
      return;
    }
    api
      .saveTranslation(
        accountId,
        emailId,
        lang,
        JSON.stringify({ subject: hasSubject ? result[0] : undefined, segments: result.slice(offset) }),
      )
      .catch(() => {});
    setHasCachedTranslation(true);
  }

  async function summarize() {
    summaryAbort.current?.abort();
    const ctl = new AbortController();
    summaryAbort.current = ctl;
    setSummary({ text: "", running: true });
    try {
      const text = await runAI(
        main.AIRequest.createFrom({ kind: "summarize", accountId, emailId, text: "", language: "" }),
        (full) => setSummary({ text: full, running: true }),
        ctl.signal,
      );
      if (!ctl.signal.aborted) setSummary({ text: text.trim(), running: false });
    } catch (err) {
      if ((err as Error).name === "AbortError") return;
      setSummary(null);
      toast.error(errorMessage(err));
    }
  }

  // 外壳的 revision 整个会话只增不减。自动标记已读只在打开这封邮件的那一次读取时做,
  // 所以与打开时的值比, 而不是与 0 比: 否则加过一次星标后, 之后打开的未读邮件都不再自动标记。
  const openedAt = useRef(revision);

  useEffect(() => {
    let cancelled = false;
    let markTimer: ReturnType<typeof setTimeout> | undefined;

    async function load() {
      setLoading(true);
      setError("");
      summaryAbort.current?.abort();
      setSummary(null);
      try {
        const detail = await api.getEmail(accountId, emailId);
        if (cancelled) return;
        setEmail(detail);
        onLoaded(detail);

        // 先问信任状态再渲染正文，否则可信发件人的图片会先被屏蔽一瞬再出现。
        const from = detail.from?.[0]?.email ?? "";
        let trusted = false;
        if (from) {
          trusted = await api.isSenderTrusted(accountId, from);
          if (!cancelled) setSenderTrusted(trusted);
        }
        if (!cancelled) setTrustPending(false);

        // 正文未缓存时再打一次网络。先渲染已有的元数据，
        // 让用户立刻看到发件人与主题，而不是盯着一个整体的加载态。
        let full = detail;
        if (!detail.bodyFetched) {
          full = await api.fetchBody(accountId, emailId);
          if (cancelled) return;
          setEmail(full);
          onLoaded(full);
        }
        rememberEmail(accountId, full, trusted);

        // 按设置标记已读。放在正文取回之后，避免网络失败时
        // 邮件已被标记已读却什么都没显示。
        if (detail.isUnread && !cancelled && revision === openedAt.current) {
          const mode =
            (await api.getSettings().catch(() => null))?.markRead ??
            "immediate";
          if (mode === "immediate") {
            onMarkRead(emailId);
          } else if (mode === "delay") {
            // 停留 3 秒才算读过; 快速翻过的邮件保持未读。
            markTimer = setTimeout(() => {
              if (!cancelled) onMarkRead(emailId);
            }, 3000);
          }
        }
      } catch (err) {
        if (!cancelled) setError(errorMessage(err));
      } finally {
        if (!cancelled) setLoading(false);
      }
    }

    load();
    return () => {
      cancelled = true;
      if (markTimer) clearTimeout(markTimer);
    };
    // onLoaded 由外壳传入且每次渲染都是新函数，列进依赖会导致反复重载。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [accountId, emailId, revision]);

  // cid → 本地预览地址，供正文里的内嵌图片使用。
  const inlineImages = useMemo(() => {
    const map: Record<string, string> = {};
    for (const a of email?.attachments ?? []) {
      const type = inlineImageType(a);
      if (a.cid && type) {
        map[a.cid.toLowerCase()] =
          // 桌面端 blobUrl 是相对路径, iOS 是 czl-local:// 的完整地址: 按页面源解析, 完整地址原样保留。
          new URL(blobUrl(accountId, { ...a, type }), window.location.origin).href;
      }
    }
    return map;
  }, [email?.attachments, accountId]);

  const listHeaders = useListHeaders(accountId, email);

  // 正文没出来时工具栏也没有, 窄屏下单独留一个返回键, 不然只能靠侧滑。
  if (error) {
    return (
      <div className="relative flex h-full items-center justify-center p-6">
        <MobileNavButton kind="back" className="absolute top-1.5 left-1.5" />
        <p className="text-destructive text-sm">{error}</p>
      </div>
    );
  }

  if (!email && mobile) return <MobileReaderSkeleton />;
  if (!email) {
    return (
      <div className="text-muted-foreground relative flex h-full items-center justify-center gap-2 text-sm">
        <MobileNavButton kind="back" className="absolute top-1.5 left-1.5" />
        <Loader2 className="size-4 animate-spin" />
        {t("载入中")}</div>
    );
  }

  const sender = email.from?.[0];
  const hereBox = email.mailboxIds?.[0] ?? "";
  // 除自己与发件人外还有别的收件人时, 手机操作栏上放「全部回复」。
  const replyAll = [...(email.to ?? []), ...(email.cc ?? [])].some((a) => {
    const address = (a.email ?? "").toLowerCase();
    return !!address && !own.has(address) && address !== sender?.email?.toLowerCase();
  });
  const aiReady = !!(ai?.enabled && ai.hasKey && ai.model);
  const canUnsubscribe = !!(listHeaders && (listHeaders.http || listHeaders.mailto));

  return (
    <div className="flex h-full flex-col">
      {reference ? (
        <ReferenceHeader onClose={reference.onClose} />
      ) : file ? (
        <FileHeader name={file.name} onClose={file.onClose} actions={actions(email)} />
      ) : mobile ? (
        <MobileReaderBar email={email} actions={actions(email)} />
      ) : (
        <EmailToolbar
          email={email}
          mailboxes={mailboxes}
          currentKind={currentKind}
          labels={labels}
          focusMode={focusMode}
          bodyAlwaysLight={bodyAlwaysLight}
          actions={actions(email)}
        />
      )}

      <ScrollArea className={bodyWide ? "min-h-0 flex-1 overflow-x-auto" : "min-h-0 flex-1"}>
        <div data-selectable className={cn("mx-auto flex max-w-4xl flex-col gap-4", mobile ? "relative px-4 pt-4 pb-8" : "p-5")}>
          {/* 正文在 iframe 里, 里面的触摸传不出来: 左边缘留一条, 从正文上也能侧滑返回。 */}
          {mobile && <div aria-hidden className="absolute inset-y-0 left-0 z-10 w-5" />}
          <h1 className={cn("leading-snug font-semibold break-words", mobile ? "text-xl" : "text-lg")}>
            {translation?.subject || email.subject || t("(无主题)")}
          </h1>

          {email.code && (
            <div className="-mt-2">
              <OtpChip code={email.code} size="md" />
            </div>
          )}

          <EmailMarks email={email} labels={labels} actions={actions(email)} />

          {mobile && !file && onOpenEmail && <ThreadStrip email={email} onOpen={onOpenEmail} />}

          {mobile ? (
            <MobileSenderRow email={email} accountId={accountId} own={own} open={showDetails} onToggle={toggleDetails} />
          ) : (
          <div className="flex items-start gap-3">
            <SenderAvatar
              email={sender?.email ?? ""}
              name={sender?.name}
              className="size-10 shrink-0"
            />

            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-baseline gap-x-2">
                {sender?.email ? (
                  <AddressChip
                    address={sender}
                    own={own.has(sender.email.toLowerCase())}
                    accountId={accountId}
                    label={displayAddress(sender)}
                    className="text-foreground text-left text-sm font-medium"
                  />
                ) : (
                  <span className="text-sm font-medium">{displayAddress(sender)}</span>
                )}
                <span className="inline-flex min-w-0 items-center gap-1.5 self-center">
                  {sender?.email && sender.name && (
                    <span className="text-muted-foreground min-w-0 text-xs break-all">
                      {sender.email}
                    </span>
                  )}
                  <SignatureBadge accountId={accountId} email={email} />
                </span>
              </div>
              <div className="text-muted-foreground mt-0.5 flex flex-wrap items-center gap-x-1 text-xs">
                <span>{t("收件人：")}</span>
                <AddressLine list={email.to} own={own} accountId={accountId} />
                <button
                  type="button"
                  className="hover:text-foreground ml-1.5 flex items-center gap-0.5"
                  aria-expanded={showDetails}
                  onClick={toggleDetails}
                >
                  <ChevronDown className={`size-3.5 transition-transform ${showDetails ? "rotate-180" : ""}`} />
                  {showDetails ? t("隐藏详情") : t("查看详情")}
                </button>
              </div>
              {email.cc && email.cc.length > 0 && (
                <div className="text-muted-foreground flex flex-wrap items-center gap-x-1 text-xs">
                  <span>{t("抄送：")}</span>
                  <AddressLine list={email.cc} own={own} accountId={accountId} />
                </div>
              )}
            </div>

            <span className="text-muted-foreground shrink-0 text-xs">
              {fullDate(email.receivedAt)}
            </span>
          </div>
          )}

          {showDetails && <EmailDetails accountId={accountId} email={email} ownAddresses={own} />}

          {!mobile && <Separator />}

          {/* AI、退订与信任状态合成一行：各占一行时，正文要往下推三四行。 */}
          {email.bodyFetched && (aiReady || canUnsubscribe || (senderTrusted && !mobile) || zoom !== 1) && (
            <div className="-my-1 flex flex-wrap items-center gap-2 text-sm">
              {aiReady && (
                <>
                  {(translation !== null ||
                    !isAlreadyInLanguage(
                      `${email.subject}
    ${email.bodyText || htmlToText(email.bodyHtml)}`,
                      ai.translateLang || defaultTranslateLang(),
                    )) &&
                    (translation === null ? (
                      <Button
                        variant="ghost"
                        size="sm"
                        className="text-muted-foreground h-7 px-2"
                        onClick={translate}
                      >
                        <Languages className="size-4" />
                        {hasCachedTranslation ? t("显示译文") : t("翻译为{0}", t(ai.translateLang || defaultTranslateLang()))}
                      </Button>
                    ) : (
                      <>
                        <span className="text-muted-foreground flex items-center gap-1.5 text-xs">
                          {translation.running ? (
                            <Loader2 className="size-3.5 animate-spin" />
                          ) : (
                            <Languages className="size-3.5" />
                          )}
                          {translation.running
                            ? t("正在翻译… {0}/{1}", translation.done, translation.total)
                            : t("已由 AI 翻译为{0}", t(ai.translateLang || defaultTranslateLang()))}
                        </span>
                        <Button
                          variant="ghost"
                          size="sm"
                          className="h-7 px-2"
                          onClick={() => {
                            translateAbort.current?.abort();
                            setTranslation(null);
                          }}
                        >
                          <Undo2 className="size-4" />
                          {translation.running ? t("停止") : t("显示原文")}
                        </Button>
                      </>
                    ))}

                  {summary === null ? (
                    <Button
                      variant="ghost"
                      size="sm"
                      className="text-muted-foreground h-7 px-2"
                      onClick={summarize}
                    >
                      <Sparkles className="size-4" />
                      {t("AI 总结")}</Button>
                  ) : (
                    <Button
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2"
                      onClick={() => {
                        summaryAbort.current?.abort();
                        setSummary(null);
                      }}
                    >
                      {summary.running ? (
                        <Loader2 className="size-4 animate-spin" />
                      ) : (
                        <Undo2 className="size-4" />
                      )}
                      {summary.running ? t("停止总结") : t("收起总结")}
                    </Button>
                  )}
                </>
              )}

              <div className="ml-auto flex items-center gap-1">
                {zoom !== 1 && <MessageZoomControl zoom={zoom} onStep={stepZoom} />}
                {senderTrusted && !mobile && (
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <span
                        className="text-muted-foreground flex size-7 items-center justify-center"
                        aria-label={t("此发件人在信任名单中，已加载远程内容")}
                      >
                        <ShieldCheck className="size-4" />
                      </span>
                    </TooltipTrigger>
                    <TooltipContent>{t("此发件人在信任名单中，已加载远程内容")}</TooltipContent>
                  </Tooltip>
                )}
                <UnsubscribeButton accountId={accountId} email={email} info={listHeaders} />
              </div>
            </div>
          )}

          {summary && (
            <div className="border-border bg-card rounded-md border px-3 py-2.5">
              <div className="text-muted-foreground mb-1.5 flex items-center gap-1.5 text-xs">
                <Sparkles className="size-3.5" />
                {t("AI 总结")}</div>
              {summary.text ? (
                <p data-select-all className="text-sm leading-relaxed whitespace-pre-wrap">{summary.text}</p>
              ) : (
                <p className="text-muted-foreground text-sm">{t("正在生成…")}</p>
              )}
            </div>
          )}

          {!reference && <MeetingCard key={email.id} accountId={accountId} email={email} ownAddresses={own} />}

          {trustPending ? null : loading && !email.bodyFetched ? (
            <div className="text-muted-foreground flex items-center gap-2 text-sm">
              <Loader2 className="size-4 animate-spin" />
              {t("正在取回正文")}</div>
          ) : (
            <>
              <EmailBanners
                accountId={accountId}
                email={email}
                info={listHeaders}
                ownAddresses={own}
              />
              {/* 附件放在正文上方：长邮件里附件沉在底部，用户常常读完才发现有附件。 */}
              <AttachmentList
                accountId={accountId}
                emailId={email.id}
                attachments={(email.attachments ?? []).filter((a) => !isSignaturePart(a))}
              />
              {
                <EmailBody
                  html={translation ? translation.html : email.bodyHtml}
                  text={translation?.text || email.bodyText}
                  translated={translation?.translated}
                  mobile={mobile}
                  zoom={zoom}
                  onZoomStep={stepZoom}
                  zoomShortcuts={active}
                  onWideChange={setBodyWide}
                  layoutKey={`${accountId}/${emailId}${translation ? ":tr" : ""}`}
                  senderEmail={sender?.email ?? ""}
                  senderTrusted={senderTrusted}
                  mode={bodyMode}
                  inlineImages={inlineImages}
                  onTrustSender={async (address) => {
                    try {
                      await api.trustSender(accountId, address);
                      forgetCachedEmails();
                      setSenderTrusted(true);
                    } catch (err) {
                      setError(errorMessage(err));
                    }
                  }}
                />
              }
            </>
          )}
        </div>
      </ScrollArea>

      {mobile && !reference && !file && (
        <MobileReaderActions
          actions={actions(email)}
          replyAll={replyAll}
          archivable={currentKind !== "archive"}
          moveItems={<MoveTargetItems targets={moveTargets(mailboxes, hereBox)} onMove={actions(email).move} />}
        >
          <ToolbarMenuItems
            email={email}
            mailboxes={mailboxes}
            labels={labels}
            inJunk={currentKind === "junk"}
            bodyAlwaysLight={bodyAlwaysLight}
            actions={actions(email)}
            inMenu={(id) =>
              id === (replyAll ? "forward" : "replyAll") || (id === "move" && currentKind !== "archive") || id === "label" || id === "junk" || id === "print"
            }
            mobile={{ mailboxId: hereBox }}
          />
        </MobileReaderActions>
      )}
    </div>
  );
}

/** 对照原邮件的标题行, 高度与写信面板的标题行一致, 两边的分隔线对齐。 */
function ReferenceHeader({ onClose }: { onClose: () => void }) {
  useI18n();
  return (
    <header className={`${MAIL_TOOLBAR_ROW} gap-2 px-3`}>
      <h2 className="flex-1 text-base font-semibold">{t("原邮件")}</h2>
      <Button variant="ghost" size="icon" className="size-8" aria-label={t("隐藏原邮件")} title={t("隐藏原邮件")} onClick={onClose}>
        <X className="size-4" />
      </Button>
    </header>
  );
}

/** 本地 .eml 的工具条: 关闭与文件名在左, 回复、全部回复、转发在右; 高度同邮件工具条。 */
function FileHeader({ name, onClose, actions }: { name: string; onClose: () => void; actions: ToolbarActions }) {
  useI18n();
  const items = [
    { icon: Reply, label: t("回复"), onClick: actions.reply },
    { icon: ReplyAll, label: t("全部回复"), onClick: actions.replyAll },
    { icon: Forward, label: t("转发"), onClick: actions.forward },
  ];
  return (
    <div className={`${MAIL_TOOLBAR_ROW} gap-1 px-2`}>
      <MobileNavButton kind="back" />
      <Button variant="ghost" size="icon" className="size-8 shrink-0" aria-label={t("关闭")} title={t("关闭")} onClick={onClose}>
        <X className="size-4" />
      </Button>
      <FileText className="text-muted-foreground size-4 shrink-0" />
      <span className="text-muted-foreground min-w-0 flex-1 truncate text-sm" title={name}>
        {name}
      </span>
      {items.map(({ icon: Icon, label, onClick }) => (
        <Button key={label} variant="ghost" size="sm" className="h-8 shrink-0" title={label} aria-label={label} onClick={onClick}>
          <Icon className="size-4" />
          <span className="hidden sm:inline">{label}</span>
        </Button>
      ))}
    </div>
  );
}

/**
 * 收件人一栏：每个地址可点开看完整邮箱，自己的显示「我」。
 * 自己有不止一个地址 (多个账号、别名) 时「我」后面带上地址, 否则看不出信是发到哪个邮箱的。
 */
function AddressLine({ list, own, accountId }: { list: Address[] | undefined; own: Set<string>; accountId: string }) {
  useI18n();
  if (!list || list.length === 0) return <span>{t("(未列出)")}</span>;
  return list.map((a, i) => (
    <span key={i}>
      <AddressChip address={a} own={own.has((a.email ?? "").toLowerCase())} showOwnAddress={own.size > 1} accountId={accountId} />
      {i < list.length - 1 && "、"}
    </span>
  ));
}

/**
 * 主题下方的待办旗标与标签 (同 Outlook 的信息栏与类别): 点旗标打开旗标菜单, 点标签打开标签菜单。
 * 没有旗标也没有标签时不占地方; 打标签走工具栏的「标签」。
 */
function EmailMarks({ email, labels, actions }: { email: EmailDetail; labels: string[]; actions: ToolbarActions }) {
  useI18n();
  const { taskFlags } = useMessageMarks();
  const state = taskFlags ? taskFlagState(email) : "none";
  const tags = email.labels ?? [];
  if (state === "none" && tags.length === 0) return null;
  return (
    <div className="-mt-2 flex flex-wrap items-center gap-1.5">
      {state !== "none" && (
        <TaskFlagMenu state={state} onSet={actions.taskFlag}>
          <button
            type="button"
            className="bg-secondary text-muted-foreground hover:text-foreground inline-flex items-center gap-1 rounded-sm px-1.5 text-xs leading-5"
          >
            <TaskFlagIcon state={state} className="size-3" />
            {state === "flagged" ? t("待办") : t("待办已完成")}
          </button>
        </TaskFlagMenu>
      )}
      {tags.length > 0 && (
        <LabelMenu current={tags} known={labels} onSet={actions.setLabel}>
          <button type="button" className="rounded-sm hover:opacity-80" aria-label={t("标签")}>
            <TagChips labels={tags} className="flex-wrap" />
          </button>
        </LabelMenu>
      )}
    </div>
  );
}

const IMAGE_EXT: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
};

/**
 * cid 内嵌图片的类型。有的发件方(如快递公司的通知)把正文图片作为附件发出,
 * 类型写成 application/octet-stream, 只有文件名看得出是图片: 这时按扩展名猜。
 * 猜错不会出事: 预览路径按内容嗅探, 不是图片就不返回。
 */
function inlineImageType(a: { type: string; name?: string }): string {
  const type = a.type.split(";")[0].trim().toLowerCase();
  if (type.startsWith("image/")) return a.type;
  if (type && type !== "application/octet-stream") return "";
  const ext = /\.([a-z0-9]+)$/i.exec(a.name ?? "")?.[1]?.toLowerCase() ?? "";
  return IMAGE_EXT[ext] ?? "";
}
