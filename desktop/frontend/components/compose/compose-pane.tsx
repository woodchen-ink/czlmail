"use client";

import { getLocale, t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Editor } from "@tiptap/react";
import {
  BookmarkPlus,
  CalendarClock,
  ChevronDown,
  Ellipsis,
  Eye,
  FileText,
  Loader2,
  MailCheck,
  PanelLeftClose,
  PanelLeftOpen,
  Paperclip,
  Signature,
  Pencil,
  Send,
  ShieldCheck,
  Sparkles,
  SquareArrowOutUpRight,
  Trash2,
  Users,
  X,
} from "lucide-react";
import { toast } from "sonner";

import { QuoteDialog } from "@/components/compose/quote-dialog";
import { RichEditor } from "@/components/compose/rich-editor";
import { useInlineImages } from "@/components/compose/inline-images";
import { SignatureMenu, SignaturePreview, signatureOf, type SignatureOverride } from "@/components/compose/signature-block";
import { SendPreviewDialog } from "@/components/compose/send-preview";
import { SpellLanguageButton, SpellMenu, useSpellcheck } from "@/components/compose/spellcheck-ui";
import { fixKeyboardLayout, isKeyboardFixShortcut, KeyboardFixButton, KeyboardFixHint } from "@/components/compose/keyboard-fix";
import { czechLayoutSetting } from "@/lib/keyboard-layout";
import { RecipientInput } from "@/components/recipient-input";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { OptionSelect } from "@/components/option-select";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Textarea } from "@/components/ui/textarea";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { ActionBar, ActionButton, BarButton, MOBILE_BAR } from "@/components/mobile-mail/bar";
import { useMobilePaneNav } from "@/components/pane-layout";
import { MAIL_TOOLBAR_ROW } from "@/lib/mail-toolbar-layout";
import {
  api,
  blobUrl,
  errorMessage,
  runAI,
  type AIConfig,
  type Address,
  type AppSettings,
  type ComposeIdentityGroup,
  type Identity,
  type Template,
  type UploadedAttachment,
} from "@/lib/api";
import { fileIcon } from "@/lib/file-icon";
import { dateTime, fileSize } from "@/lib/format";
import { blockOnInvalidField, DateInput, keepDialogOnEscape, TimeInput } from "@/components/date-input";
import { isSendShortcut, sendAriaKeys, sendShortcutText, useShortcuts } from "@/lib/shortcuts";
import { editorHtmlToEmail, htmlToText, isHtmlEmpty, sanitizeInline, textToEditorHtml } from "@/lib/html";
import { allowDraftLeave, hasDraftContent } from "@/lib/draft-transition";
import { onFileDrop } from "@/lib/file-drop";
import { main, store } from "@/wailsjs/go/models";

export interface ComposeDraft {
  to: string;
  cc: string;
  bcc?: string;
  subject: string;
  /** 用户可编辑的正文 HTML。 */
  html: string;
  /** 回复/转发时附在签名之后的引用内容(HTML), 不进编辑器。 */
  quoteHtml?: string;
  /** 续编草稿时草稿里的签名 (HTML); 与所选身份自己的签名不同时照它用 (当时借用了别的签名)。 */
  signatureHtml?: string;
  inReplyTo?: string;
  references?: string[];
  attachments?: UploadedAttachment[];
  /** 原邮件的内嵌图片(正文 cid: 引用), 回复与转发时随引用一起发出, 不在附件栏显示。 */
  inlineParts?: InlinePart[];
  /** 编辑已有草稿时的草稿 id。 */
  draftId?: string;
  /** 回复的原邮件, 供 AI 起草回复使用。 */
  replyTo?: { accountId: string; emailId: string };
  /** 转发的原邮件; 与 replyTo 一起决定写信时盖在侧栏与列表上对照的那封。 */
  forwardOf?: { accountId: string; emailId: string };
  /**
   * 优先用作发件身份的地址, 按顺序匹配。回复/转发是原邮件寄到的地址(对方写给 support@a 就用 support@a 回),
   * 续编草稿是草稿的发件人; 都匹配不上时按默认身份。
   */
  fromCandidates?: string[];
  /** 回复全部: 身份加载后从抄送里去掉自己的地址(本账号的全部发件身份与登录地址)。 */
  dropOwnFromCc?: boolean;
  /**
   * 回复时原邮件的发件人与收件人。发件人是自己的身份(回复自己发出的邮件)时,
   * 收件人改回原收件人(回复全部再带原抄送), 而不是发给自己。身份要等面板加载才知道, 所以在这里换。
   */
  original?: { from: string; to: string; cc: string };
  /**
   * 写信用的账号。回复、转发、续编草稿时是原邮件所在账号(引用的附件 blob 只在该账号可用,
   * 发件身份也取自它); 新写的信不填, 由外壳按当前视图决定。
   */
  accountId?: string;
}

export interface InlinePart {
  blobId: string;
  type: string;
  name: string;
  cid: string;
}

interface Props {
  accountId: string;
  draft: ComposeDraft;
  onClose: () => void;
  onSent: () => void;
  leaveRef: { current: (() => Promise<boolean>) | null };
  /** 对照原邮件的开关; 没有原邮件或布局放不下 (窄屏、专注阅读) 时不传, 不显示按钮。 */
  sourcePanel?: { open: boolean; onToggle: () => void };
  /**
   * 「在新窗口中打开」(同 Outlook): 写好的已存成草稿, 由外壳在新窗口里接着写这封草稿并关掉这个面板。
   * draftId 为空: 还什么都没写的新邮件, 新窗口里是空白的新邮件。不传时不显示按钮 (已经在单独的窗口里、手机上)。
   */
  onPopOut?: (target: { accountId: string; draftId: string; subject: string }) => void;
  /** 外壳从别处 (双击列表里正开着的这封草稿) 要把面板挪到新窗口时调用, 同点按钮。 */
  popOutRef?: { current: (() => void) | null };
  /** 每次存好草稿之后 (存草稿是建新删旧, id 会变): 单独的写信窗口据此告诉主窗口它正在写哪封。 */
  onDraftSaved?: (saved: { accountId: string; draftId: string }) => void;
}

const AUTOSAVE_MS = 4000;
// 与界面语言无关: 按收件人可能用的语言都查。捷克语、俄语取词干覆盖变格:
// příloha/v příloze/přikládám/přiložený, вложение/вложил/прилагаю/прикрепил; 不收 приложен (会命中「приложение」应用程序)。
const ATTACHMENT_WORDS = ["附件", "附上", "见附", "attached", "attachment", "enclosed", "příloh", "příloze", "přiklád", "přilož", "влож", "прилага", "прикреп"];
const LANGUAGES = ["简体中文", "English", "Čeština", "日本語", "한국어", "Deutsch", "Français", "Español", "Русский"];

/**
 * 写信面板, 占据阅读窗格。
 *
 * 签名与引用不放进编辑器: 切换发件身份时签名要整体替换, 放在编辑器里就得在用户改过的 HTML 里
 * 找旧签名; 分开放, 发送时再按「正文 + 分隔线 + 签名 + 引用」拼起来。
 */
export function ComposePane({ accountId, draft, onClose, onSent, leaveRef, sourcePanel, onPopOut, popOutRef, onDraftSaved }: Props) {
  useI18n();
  // 转发 (含多选后作为附件转发): 打开时就带着邮件原文 (.eml) 的也算, 续编草稿箱里的转发同样显示「转发」。
  const isForward = !!draft.forwardOf || !!draft.attachments?.some((a) => a.type === "message/rfc822");
  // 发件人下拉: 写信账号的身份在前, 有别的登录时再列它们个人账号的身份 (#15)。
  const [groups, setGroups] = useState<ComposeIdentityGroup[]>([]);
  // 发件账号: 起初是写信账号, 选了别的账号的身份后跟着换; 草稿、发送、附件都落在这里。
  const [sendAccount, setSendAccount] = useState(accountId);
  const [identityId, setIdentityId] = useState("");
  // 这一封不用所选身份自己的签名时用的签名 (借用别的身份的, 或服务器不让改身份时只用在这一封的), 换发件人也不变。
  const [sigOverride, setSigOverride] = useState<SignatureOverride | null>(null);
  const identities = useMemo(() => groups.find((g) => g.accountId === sendAccount)?.identities ?? [], [groups, sendAccount]);
  // 原邮件的内嵌部件 (回复、转发), 换发件账号时随附件一起搬过去。
  const [inlineParts, setInlineParts] = useState<InlinePart[]>(draft.inlineParts ?? []);
  // 引用 (回复、转发的原邮件): 用户可以删掉或改写, 只影响这一封。改过之后发送时只带引用里还用到的内嵌图片。
  const [quoteHtml, setQuoteHtml] = useState(draft.quoteHtml ?? "");
  const quoteChanged = quoteHtml !== (draft.quoteHtml ?? "");
  const [quoteEditing, setQuoteEditing] = useState(false);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [ai, setAI] = useState<AIConfig | null>(null);
  const [templates, setTemplates] = useState<Template[]>([]);
  const [to, setTo] = useState(draft.to);
  const [cc, setCc] = useState(draft.cc);
  const [bcc, setBcc] = useState(draft.bcc ?? "");
  const [showCc, setShowCc] = useState(!!draft.cc);
  const [showBcc, setShowBcc] = useState(!!draft.bcc);
  const [subject, setSubject] = useState(draft.subject);
  const [html, setHtml] = useState(draft.html);
  const [attachments, setAttachments] = useState<UploadedAttachment[]>(draft.attachments ?? []);
  const [receipt, setReceipt] = useState(false);
  const [separately, setSeparately] = useState(false);
  // 用户对 S/MIME 签名开关的选择, 只对选择时的发件地址有效; 换了发件人就回到该地址的默认值。
  const [signChoice, setSignChoice] = useState<{ email: string; on: boolean } | null>(null);
  const [uploading, setUploading] = useState(false);
  const [sending, setSending] = useState(false);
  const [maxDelay, setMaxDelay] = useState(0);
  const [scheduleOpen, setScheduleOpen] = useState(false);
  const [scheduleDay, setScheduleDay] = useState("");
  const [scheduleTime, setScheduleTime] = useState("");
  // Local date and time; new Date("YYYY-MM-DDTHH:mm") reads it in the local zone.
  const scheduleAt = scheduleDay && scheduleTime ? `${scheduleDay}T${scheduleTime}` : "";
  const [confirm, setConfirm] = useState<null | { message: string; proceed: () => void }>(null);
  const [aiPanel, setAIPanel] = useState<null | { title: string; text: string; running: boolean }>(null);
  const [replyIntentOpen, setReplyIntentOpen] = useState(false);
  // 「预览发出的邮件」打开时拼好的整封 HTML; null = 没有打开。
  const [previewHtml, setPreviewHtml] = useState<string | null>(null);
  const [intent, setIntent] = useState("");

  const editorRef = useRef<Editor | null>(null);
  // 同一个编辑器再存一份 state, 给按它渲染的部分 (键盘布局纠正) 用。
  const [editor, setEditor] = useState<Editor | null>(null);
  // 键盘布局纠正只对捷克语用户有用, 设置里关着 (非捷克语界面的默认) 时不出现。每次渲染读一次, 设置改了下次渲染生效。
  const keyboardFix = czechLayoutSetting(getLocale()) !== "off";
  const spell = useSpellcheck(editor);
  // 粘贴进正文的图片上传成内嵌部件 (cid:), 与原邮件的内嵌图片一起放在 inlineParts 里。
  const inlineImages = useInlineImages({ editor, html, sendAccount, inlineParts, setInlineParts });
  const embedding = inlineImages.embedding;
  // 「发送」的键位, 用户可以在设置里改 (lib/shortcuts); 按键时 isSendShortcut 读同一份。
  const sendKeys = useShortcuts().send;
  // 打开写信面板时光标落在第一个空着的地方, 不用先点鼠标: 新邮件、转发 → 收件人,
  // 从通讯录写信 → 主题, 回复 → 正文开头 (引用在下面)。
  const initialFocus = !draft.to.trim() ? "to" : !draft.subject.trim() ? "subject" : "body";
  const rootRef = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState(false);

  // 预览引用时把 cid: 换成本地地址; 发出去的邮件里保留 cid:, 由随信的内嵌部件解析。
  const quotePreview = useMemo(() => {
    if (!quoteHtml) return "";
    let html = sanitizeInline(quoteHtml);
    for (const p of inlineParts) {
      html = html.split(`cid:${p.cid}`).join(blobUrl(sendAccount, p));
    }
    return html;
  }, [quoteHtml, inlineParts, sendAccount]);

  // 从资源管理器把文件拖进写信面板即作为附件上传。写信面板不可见(切到别的模块)时不接管。
  useEffect(() => {
    const offDrop = onFileDrop((paths) => {
      if (!rootRef.current || rootRef.current.offsetParent === null) return false;
      setDragging(false);
      setUploading(true);
      api
        .attachPaths(sendAccount, paths)
        .then((list) => {
          if (list?.length) {
            setAttachments((prev) => [...prev, ...list]);
            markDirty();
            toast.success(t("已添加 {0} 个附件", list.length));
          }
        })
        .catch((err) => toast.error(errorMessage(err)))
        .finally(() => setUploading(false));
      return true;
    });
    return offDrop;
    // markDirty 是稳定的 useCallback。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sendAccount]);
  const draftId = useRef(draft.draftId ?? "");
  // 草稿所在的账号: 换了发件账号后, 下一次保存存进新账号, 再删掉这里的旧草稿。
  const draftAccount = useRef(accountId);
  const dirty = useRef(false);
  const editRevision = useRef(0);
  const saving = useRef<Promise<boolean> | null>(null);
  const aiAbort = useRef<AbortController | null>(null);
  // 保存是"建新删旧": 旧草稿删掉后, 它的部件 blob 在有的服务器 (czlmail-gateway) 上随之失效。
  // 这里记下每次保存后附件换成的新 blob, 之后的保存与发送都改用新的 (state 可能还没更新, 闭包里是旧值)。
  const movedBlobs = useRef(new Map<string, string>());
  const currentBlob = (blobId: string) => {
    let id = blobId;
    for (let i = 0; i < 32 && movedBlobs.current.has(id); i++) id = movedBlobs.current.get(id)!;
    return id;
  };

  useEffect(() => {
    let cancelled = false;
    Promise.all([
      api.listComposeIdentities(accountId).catch(() => []),
      api.getSettings().catch(() => null),
      api.getAIConfig().catch(() => null),
      api.listTemplates().catch(() => []),
      api.ownAddresses().catch(() => []),
    ]).then(([groupList, st, aiCfg, tpls, ownList]) => {
      if (cancelled) return;
      const all = groupList ?? [];
      setGroups(all);
      // 默认身份只在写信账号里选 (回复 / 续编草稿沿用原邮件的账号), 规则不变: 匹配的地址 > 设置 > 登录地址 > 首个。
      const first = all.find((g) => g.accountId === accountId);
      const list = first?.identities ?? [];
      setSendAccount(accountId);
      setSettings(st);
      setAI(aiCfg);
      setTemplates(tpls ?? []);
      if (st) setReceipt(st.readReceiptDefault);
      const preferred = st?.defaultIdentities?.[accountId];
      // 没有设置默认身份时, 优先用与写信账号所属登录同地址的身份。
      const login = first?.username?.toLowerCase() ?? "";
      const byAddress = (addr: string) => list.find((i) => i.email.toLowerCase() === addr.toLowerCase());
      const matched = (draft.fromCandidates ?? []).map(byAddress).find(Boolean);
      const chosen = matched ?? list.find((i) => i.id === preferred) ?? byAddress(login) ?? list[0];
      setIdentityId(chosen?.id ?? "");
      // 续编草稿: 草稿里的签名与身份自己的不同 (当时借用了别的签名) 就照草稿里的用。
      const saved = draft.signatureHtml ? sanitizeInline(draft.signatureHtml) : "";
      const squash = (h: string) => h.replace(/\s+/g, " ").trim();
      if (squash(saved) && squash(saved) !== squash(signatureOf(chosen))) {
        setSigOverride({ html: saved });
        // 草稿里的签名是「我的签名」之一时照样注明是哪一个 (菜单里打勾、可编辑)。
        api
          .listLibrarySignatures()
          .then((lib) => {
            const hit = (lib ?? []).find((s) => squash(sanitizeInline(s.html)) === squash(saved));
            if (!hit || cancelled) return;
            setSigOverride((cur) => (cur && cur.html === saved && !cur.libraryId ? { ...cur, libraryId: hit.id, libraryName: hit.name } : cur));
          })
          .catch(() => {});
      }
      // 自己的地址: 所有登录的登录名与发件身份, 回复时据此不发给自己、从抄送里去掉自己。
      const own = new Set([login, ...list.map((i) => i.email.toLowerCase()), ...(ownList ?? [])].filter(Boolean));
      const orig = draft.original;
      if (orig && own.has(orig.from.toLowerCase())) {
        // 原收件人里也可能有自己(发给自己的另一个地址), 去掉后为空就保留原样。
        const recipients = withoutAddresses(orig.to, own) || orig.to;
        // 只在用户还没改过时替换。
        setTo((prev) => (prev === draft.to ? recipients : prev));
        if (draft.dropOwnFromCc) {
          setCc((prev) => (prev === draft.cc ? withoutAddresses(orig.cc, own) : withoutAddresses(prev, own)));
        }
      } else if (draft.dropOwnFromCc) {
        setCc((prev) => withoutAddresses(prev, own));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [accountId]);

  // 定时发送的上限随发件账号的服务器。
  useEffect(() => {
    let cancelled = false;
    api
      .maxDelayedSend(sendAccount)
      .catch(() => 0)
      .then((delay) => !cancelled && setMaxDelay(delay ?? 0));
    return () => {
      cancelled = true;
    };
  }, [sendAccount]);

  const identity = identities.find((i) => i.id === identityId);

  // 「预览发出的邮件」里的内嵌图片: cid → 本地地址 (与阅读栏相同, 按页面源解析成完整地址)。
  const previewImages = useMemo(
    () => Object.fromEntries(inlineParts.map((p) => [p.cid.toLowerCase(), new URL(blobUrl(sendAccount, p), window.location.origin).href])),
    [inlineParts, sendAccount],
  );

  const ownSignature = useMemo(() => signatureOf(identity), [identity]);
  const signatureHtml = sigOverride ? sigOverride.html : ownSignature;
  const separator = settings?.signatureSeparator ?? true;
  const smime = identity ? settings?.smimeSigning?.[identity.email.toLowerCase()] : undefined;
  // S/MIME 签名开关只在所选发件地址配置了证书时出现, 默认值取该地址的「写信时默认签名」。
  const canSign = !!smime?.thumbprint;
  const sign = canSign && (signChoice && signChoice.email === identity?.email ? signChoice.on : !!smime?.auto);

  const markDirty = useCallback(() => {
    ++editRevision.current;
    dirty.current = true;
  }, []);

  /**
   * forSend: 发送 (含定时、分开发送) 时为 true。存草稿始终带上全部内嵌部件: 保存是"建新删旧",
   * 没带上的部件 blob 随旧草稿一起失效, 之后撤销删除或把图片改回引用, cid: 就指向不存在的 blob (blobNotFound)。
   */
  function buildRequest(forSend = false): main.ComposeRequest {
    const parts = [editorHtmlToEmail(html)];
    if (signatureHtml) parts.push((separator ? "<p>-- </p>" : "") + `<div class="signature">${signatureHtml}</div>`);
    if (quoteHtml) parts.push(sanitizeInline(quoteHtml));
    const fullHtml = parts.join("");
    // 删掉或改过引用后, 发送时不带不再引用的内嵌图片 (否则收件人会看到多出来的附件)。
    // 从草稿箱续编时看不出之前改没改过 (草稿里留着全部部件), 同样按引用过滤。
    const prune = forSend && (quoteChanged || !!draft.draftId);
    const lower = fullHtml.toLowerCase();
    const sentParts = prune ? inlineParts.filter((p) => lower.includes(`cid:${p.cid.toLowerCase()}`)) : inlineParts;
    return main.ComposeRequest.createFrom({
      accountId: sendAccount,
      identityId,
      to: parseAddresses(to),
      cc: parseAddresses(cc),
      bcc: parseAddresses(bcc),
      subject,
      htmlBody: fullHtml,
      textBody: htmlToText(fullHtml),
      inReplyTo: draft.inReplyTo ?? "",
      references: draft.references ?? [],
      attachments: [
        ...attachments.map((a) => ({ blobId: currentBlob(a.blobId), type: a.type, name: a.name, cid: "" })),
        ...sentParts
          // 粘贴后又删掉的图片不随信发出; 原邮件带来的内嵌部件只在删改过引用时才按引用筛选。
          .filter((p) => !inlineImages.isOwn(p.cid) || fullHtml.includes(`cid:${p.cid}`))
          .map((p) => ({ blobId: currentBlob(p.blobId), type: p.type, name: p.name, cid: p.cid })),
      ],
      draftId: draftId.current,
      draftAccountId: draftAccount.current,
      requestReadReceipt: receipt,
      sendAt: "",
      sendSeparately: separately,
      sign: canSign && sign,
    });
  }

  /** 保存后附件改指向新草稿里的部件; 与 req.attachments 一一对应。不算改动, 不触发再次保存。 */
  function rebindBlobs(sent: main.AttachmentRef[], saved: main.AttachmentRef[], had: Set<string>) {
    // 保存时已有、却没随这次保存发出的粘贴图片 (删掉了), 它的 blob 跟着旧草稿删掉了; 去掉部件,
    // 撤销删除时会用原图重新上传。按这次请求判断而不是按当前正文: 保存途中撤销了删除, 正文里又有它,
    // 部件却已失效。保存途中才传完的图片不在 had 里, 留着。
    const sentCids = new Set(sent.map((a) => a.cid).filter(Boolean));
    setInlineParts((prev) => {
      const next = prev.filter((p) => !inlineImages.isOwn(p.cid) || !had.has(p.cid) || sentCids.has(p.cid));
      return next.length === prev.length ? prev : next;
    });
    const moved = new Map<string, string>();
    sent.forEach((a, i) => {
      const next = saved[i]?.blobId;
      if (a.blobId && next && next !== a.blobId) moved.set(a.blobId, next);
    });
    if (moved.size === 0) return;
    for (const [from, to] of moved) movedBlobs.current.set(from, to);
    setAttachments((prev) => prev.map((a) => ({ ...a, blobId: currentBlob(a.blobId) })) as UploadedAttachment[]);
    setInlineParts((prev) => prev.map((p) => ({ ...p, blobId: currentBlob(p.blobId) })));
  }

  const hasContent = hasDraftContent(to, cc, bcc, subject, !isHtmlEmpty(html), attachments.length);
  const saveDraft = useCallback(async () => {
    if (!dirty.current) return (await saving.current) ?? true;
    if (sending || !identityId) return false;
    // 什么都没写时不在服务器上留空草稿。
    if (!hasContent && !draftId.current) return true;
    dirty.current = false;
    // 保存排队执行: 每次保存都是"建新删旧", 上一次没返回就开始下一次时,
    // 两次拿到的是同一个旧 id, 先建的那份不会被任何一次删掉, 发送后留在草稿箱。
    const prev = saving.current;
    const run = (async () => {
      await prev;
      try {
        const req = buildRequest();
        const had = new Set(inlineParts.map((p) => p.cid));
        const saved = await api.saveDraftRefs(req);
        draftId.current = saved.draftId;
        draftAccount.current = req.accountId;
        rebindBlobs(req.attachments ?? [], saved.attachments ?? [], had);
        onDraftSaved?.({ accountId: req.accountId, draftId: saved.draftId });
        return true;
      } catch (err) {
        dirty.current = true;
        console.warn("save draft", err);
        return false;
      }
    })();
    saving.current = run;
    return await run;
    // buildRequest 读取的是当前 state, 由下面的定时器在每次变化后重新调度。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sending, identityId, sendAccount, hasContent, to, cc, bcc, subject, html, attachments, inlineParts, receipt, separately, signatureHtml, quoteHtml, onDraftSaved]);

  useEffect(() => {
    if (!dirty.current) return;
    const t = setTimeout(saveDraft, AUTOSAVE_MS);
    return () => clearTimeout(t);
  }, [saveDraft]);

  /**
   * 离开写信面板时保留写好的内容: 有改动就存草稿, 从不发送。
   * 用户关闭时 (dropEmpty) 内容被清空的草稿删掉; 面板被卸掉时只存不删。
   */
  async function keep(dropEmpty: boolean) {
    if (sending || uploading) return false;
    // 写不到服务器 (多半是断网) 时问一次是否仍要离开, 否则面板关不掉也切不走。
    // 选了离开就放弃这次没存下的改动, 同一次离开里再调 keep 不会重复问。
    const leaveUnsaved = (message: string) => {
      if (!window.confirm(message)) return false;
      dirty.current = false;
      return true;
    };
    aiAbort.current?.abort();
    const beforeDelete = editRevision.current;
    return allowDraftLeave(async () => {
      if (dirty.current && !identityId && hasContent) {
        toast.error(t("没有可用的发件身份"));
        return leaveUnsaved(t("草稿没能保存，离开会丢掉这次的改动。仍要离开？"));
      }
      if (dropEmpty && !hasContent) {
        await saving.current;
        if (editRevision.current !== beforeDelete) return false;
        if (draftId.current) {
          try {
            await api.discardDraft(draftAccount.current, draftId.current);
            draftId.current = "";
          } catch (err) {
            toast.error(errorMessage(err));
            return leaveUnsaved(t("服务器上的草稿没能删除，仍要关闭？"));
          }
        }
        return true;
      }
      const changed = dirty.current;
      if (!(await saveDraft())) {
        toast.error(t("保存失败"));
        return leaveUnsaved(t("草稿没能保存，离开会丢掉这次的改动。仍要离开？"));
      }
      if (changed && hasContent) toast.success(t("已存为草稿"));
      return true;
    }, () => editRevision.current);
  }

  // 在换掉写信面板之前问 keep, 而不是在卸载时才存: 存不上时面板还在, 改动还能接着编辑。
  useLayoutEffect(() => {
    leaveRef.current = () => keep(false);
    if (popOutRef) popOutRef.current = onPopOut ? () => void popOut() : null;
    return () => {
      leaveRef.current = null;
      if (popOutRef) popOutRef.current = null;
    };
  });

  async function close() {
    if (await keep(true)) onClose();
  }

  /** 挪到新窗口: 先存草稿 (刚打开、还没改过的回复与转发也存一份), 新窗口读这封草稿接着写。 */
  async function popOut() {
    if (!onPopOut || sending || uploading) return;
    aiAbort.current?.abort();
    if (hasContent && !draftId.current) dirty.current = true;
    if (!(await saveDraft())) {
      toast.error(t("保存失败"));
      return;
    }
    const id = draftId.current;
    onPopOut({ accountId: id ? draftAccount.current : sendAccount, draftId: id, subject });
  }

  async function discard() {
    aiAbort.current?.abort();
    await saving.current;
    if (draftId.current) {
      try {
        await api.discardDraft(draftAccount.current, draftId.current);
      } catch (err) {
        toast.error(errorMessage(err));
        // 断网时删不掉: 草稿留在服务器上, 用户仍可以关掉面板。
        if (!window.confirm(t("服务器上的草稿没能删除，仍要关闭？"))) return;
      }
    }
    dirty.current = false;
    onClose();
  }

  async function addAttachments() {
    if (uploading) return;
    setUploading(true);
    try {
      const uploaded = await api.addAttachments(sendAccount);
      if (uploaded?.length) {
        setAttachments((prev) => [...prev, ...uploaded]);
        markDirty();
      }
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setUploading(false);
    }
  }

  async function applyTemplate(template: Template) {
    try {
      const recipient = parseAddresses(to)[0];
      const fill = await api.applyTemplate(template.id, {}, recipient?.name || "");
      if (fill.subject && !subject.trim()) setSubject(fill.subject);
      const body = fill.isHtml ? fill.body : textToEditorHtml(fill.body);
      editorRef.current?.commands.setContent(body + (isHtmlEmpty(html) ? "" : html));
      if (!to.trim() && fill.to?.length) setTo(fill.to.join(", "));
      if (!cc.trim() && fill.cc?.length) {
        setCc(fill.cc.join(", "));
        setShowCc(true);
      }
      markDirty();
      if (fill.unresolved?.length) {
        toast.warning(t("模板里还有未填写的占位符：{0}", fill.unresolved.map((n) => `{{${n}}}`).join("、")));
      }
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  async function saveAsTemplate() {
    const name = window.prompt(t("模板名称"), subject || t("新模板"));
    if (!name?.trim()) return;
    try {
      await api.saveTemplate(store.Template.createFrom({ id: "", name: name.trim(), category: "", subject, body: html, isHtml: true }));
      toast.success(t("已保存为模板"));
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  function checks(then: () => void) {
    if (parseAddresses(to).length + parseAddresses(cc).length + parseAddresses(bcc).length === 0) {
      toast.error(t("请填写收件人"));
      return;
    }
    if (!identityId) {
      toast.error(t("没有可用的发件身份"));
      return;
    }
    const text = htmlToText(html).toLowerCase();
    if ((settings?.warnMissingAttachment ?? true) && attachments.length === 0 && ATTACHMENT_WORDS.some((w) => text.includes(w) || subject.toLowerCase().includes(w))) {
      setConfirm({ message: t("正文提到了附件，但还没有添加附件。仍然发送？"), proceed: then });
      return;
    }
    if ((settings?.warnEmptySubject ?? true) && !subject.trim()) {
      setConfirm({ message: t("这封邮件没有主题。仍然发送？"), proceed: then });
      return;
    }
    then();
  }

  async function send(sendAt = "") {
    if (sending || uploading || embedding) return;
    setSending(true);
    await saving.current;
    try {
      const req = buildRequest(true);
      req.sendAt = sendAt;
      await api.sendEmail(req);
      toast.success(sendAt ? t("已安排在 {0} 发送", dateTime(new Date(sendAt))) : separately ? t("已分别发送") : t("已发送"));
      onSent();
      onClose();
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setSending(false);
    }
  }

  function schedule(date: Date) {
    if (date.getTime() <= Date.now() + 60_000) {
      toast.error(t("定时发送的时间需要晚于现在"));
      return;
    }
    if (maxDelay > 0 && date.getTime() > Date.now() + maxDelay * 1000) {
      toast.error(t("服务器最多支持延后 {0} 天发送", Math.floor(maxDelay / 86400)));
      return;
    }
    checks(() => send(date.toISOString()));
  }

  // 快捷键发送延后一拍执行, 要取到那时最新的状态, 所以经 ref 调。
  const sendNow = useRef(() => {});
  useLayoutEffect(() => {
    sendNow.current = () => checks(() => send());
  });

  async function runAITask(title: string, req: main.AIRequest) {
    aiAbort.current?.abort();
    const ctl = new AbortController();
    aiAbort.current = ctl;
    setAIPanel({ title, text: "", running: true });
    try {
      const text = await runAI(req, (full) => setAIPanel((p) => (p ? { ...p, text: full } : p)), ctl.signal);
      setAIPanel((p) => (p ? { ...p, text, running: false } : p));
    } catch (err) {
      if ((err as Error).name === "AbortError") return;
      toast.error(errorMessage(err));
      setAIPanel(null);
    }
  }

  function applyAI(mode: "replace" | "insert") {
    if (!aiPanel || !editorRef.current) return;
    const generated = textToEditorHtml(aiPanel.text.trim());
    if (mode === "replace") editorRef.current.commands.setContent(generated, { emitUpdate: true });
    else editorRef.current.chain().focus().insertContent(generated).run();
    markDirty();
    setAIPanel(null);
  }

  const aiReady = !!ai?.enabled && ai.hasKey && !!ai.model && !!ai.baseUrl;
  const bodyText = () => htmlToText(html);

  const aiMenu = aiReady ? (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" className="h-7 gap-1">
          <Sparkles className="size-4" />
          AI
          <ChevronDown className="size-3" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-52">
        {draft.replyTo && (
          <>
            <DropdownMenuItem onSelect={() => setReplyIntentOpen(true)}>{t("帮我写回复…")}</DropdownMenuItem>
            <DropdownMenuSeparator />
          </>
        )}
        <DropdownMenuItem
          disabled={isHtmlEmpty(html)}
          onSelect={() => runAITask(t("优化正文"), main.AIRequest.createFrom({ kind: "polish", text: bodyText() }))}
        >
          {t("优化润色正文")}</DropdownMenuItem>
        <DropdownMenuLabel className="text-muted-foreground text-xs">{t("把正文翻译成")}</DropdownMenuLabel>
        {LANGUAGES.map((lang) => (
          <DropdownMenuItem
            key={lang}
            disabled={isHtmlEmpty(html)}
            onSelect={() => runAITask(t("翻译成{0}", t(lang)), main.AIRequest.createFrom({ kind: "translate_text", text: bodyText(), language: lang }))}
          >
            {t(lang)}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  ) : null;

  /** 删掉这一封的引用; 提示里可以撤销。 */
  function removeQuote() {
    const previous = quoteHtml;
    setQuoteHtml("");
    markDirty();
    toast(t("已删除引用"), {
      action: {
        label: t("撤销"),
        onClick: () => {
          setQuoteHtml(previous);
          markDirty();
        },
      },
    });
  }

  const fromLabel = (i: Identity) => (i.name ? `${i.name} <${i.email}>` : i.email);
  // 有别的登录时下拉按账号分组, 组名标出登录的用户与服务器 (共享邮箱写邮箱名)。
  const groupLabel = (g: ComposeIdentityGroup) =>
    `${g.accountName && g.accountName.toLowerCase() !== g.username.toLowerCase() ? g.accountName : g.username} · ${g.server}`;

  /**
   * 选发件身份。换到别的账号 (别的登录) 的身份时, 已上传的附件与引用的内嵌图片只在原账号可用,
   * 先搬到新账号; 搬不过去就保持原来的发件人。草稿下一次保存时存进新账号, 原账号里的旧草稿由后端删掉。
   */
  async function chooseIdentity(key: string) {
    const cut = key.indexOf("/");
    const acc = key.slice(0, cut);
    const id = key.slice(cut + 1);
    if (acc === sendAccount) {
      setIdentityId(id);
      markDirty();
      return;
    }
    // 正在进行的保存用的是原账号, 等它落地, 草稿 id 与所在账号才对得上。
    await saving.current;
    const refs = [
      ...attachments.map((a) => main.AttachmentRef.createFrom({ blobId: currentBlob(a.blobId), type: a.type, name: a.name, cid: "" })),
      ...inlineParts.map((p) => main.AttachmentRef.createFrom({ blobId: currentBlob(p.blobId), type: p.type, name: p.name, cid: p.cid })),
    ];
    if (refs.length > 0) {
      setUploading(true);
      try {
        const moved = (await api.transferAttachments(sendAccount, acc, refs)) ?? [];
        setAttachments((prev) => prev.map((a, i) => ({ ...a, blobId: moved[i]?.blobId ?? a.blobId })) as UploadedAttachment[]);
        setInlineParts((prev) => prev.map((p, i) => ({ ...p, blobId: moved[attachments.length + i]?.blobId ?? p.blobId })));
      } catch (err) {
        toast.error(t("附件没能转到所选发件人的账号，仍用原来的发件人：{0}", errorMessage(err)));
        return;
      } finally {
        setUploading(false);
      }
    }
    setSendAccount(acc);
    setIdentityId(id);
    markDirty();
  }

  const mobile = useMobilePaneNav() !== null;
  const title = draft.replyTo ? t("回复") : isForward ? t("转发") : t("新邮件");
  // 手机: 发送在顶栏, 其余操作带文字贴底; 收件人、主题与正文一起滚动, 键盘弹起后正文才有地方。
  const sendButtons = (
    <div className="flex">
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            className={cn(maxDelay > 0 && "rounded-r-none")}
            onClick={() => checks(() => send())}
            disabled={sending || uploading || embedding}
            aria-keyshortcuts={sendAriaKeys(sendKeys)}
          >
            {sending ? <Loader2 className="size-4 animate-spin" /> : <Send className="size-4" />}
            {t("发送")}</Button>
        </TooltipTrigger>
        <TooltipContent>{sendKeys.length > 0 ? `${t("发送")} (${sendShortcutText(sendKeys)})` : t("发送")}</TooltipContent>
      </Tooltip>
      {maxDelay > 0 && (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button className="border-primary-foreground/20 rounded-l-none border-l px-2" aria-label={t("定时发送")} disabled={sending || uploading || embedding}>
              <ChevronDown className="size-4" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-56">
            <DropdownMenuLabel className="flex items-center gap-1.5">
              <CalendarClock className="size-4" />
              {t("定时发送")}</DropdownMenuLabel>
            {schedulePresets().map((p) => (
              <DropdownMenuItem key={p.label} onSelect={() => schedule(p.date)}>
                <span className="flex-1">{p.label}</span>
                <span className="text-muted-foreground text-xs">{dateTime(p.date)}</span>
              </DropdownMenuItem>
            ))}
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={() => setScheduleOpen(true)}>{t("自定义时间…")}</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      )}
    </div>
  );
  const templateItems = (
    <>
      <DropdownMenuLabel>{t("插入模板")}</DropdownMenuLabel>
      {templates.length === 0 && <p className="text-muted-foreground px-2 py-1.5 text-xs">{t("还没有模板")}</p>}
      {templates.map((t) => (
        <DropdownMenuItem key={t.id} onSelect={() => applyTemplate(t)}>
          <span className="min-w-0 flex-1 truncate">{t.name}</span>
          {t.category && <span className="text-muted-foreground text-xs">{t.category}</span>}
        </DropdownMenuItem>
      ))}
      <DropdownMenuSeparator />
      <DropdownMenuItem onSelect={saveAsTemplate}>
        <BookmarkPlus className="size-4" />
        {t("存为模板")}
      </DropdownMenuItem>
    </>
  );
  const signatureMenu = (trigger?: React.ReactNode) => (
    <SignatureMenu
      trigger={trigger}
      accountId={sendAccount}
      identity={identity}
      override={sigOverride}
      onOverride={(o) => {
        setSigOverride(o);
        markDirty();
      }}
      onIdentitySaved={(h, text) => {
        setGroups((gs) =>
          gs.map((g) =>
            g.accountId !== sendAccount
              ? g
              : main.ComposeIdentityGroup.createFrom({
                  ...g,
                  identities: g.identities.map((i) => (i.id === identityId ? main.Identity.createFrom({ ...i, htmlSignature: h, textSignature: text }) : i)),
                }),
          ),
        );
        markDirty();
      }}
    />
  );

  return (
    <div
      ref={rootRef}
      className="relative flex h-full min-h-0 flex-col"
      onDragEnter={(e) => e.dataTransfer.types.includes("Files") && setDragging(true)}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragging(false);
      }}
      onDrop={() => setDragging(false)}
      onKeyDownCapture={(e) => {
        // 正文里的「发送」在捕获阶段拿走, 不交给编辑器: 键位可以改成编辑器自己也用的键
        // (Ctrl+Enter 是换行, Ctrl+B 是加粗), 等冒泡上来时编辑器已经先执行了, 发出去的信里会多一个换行。
        if (!editor?.view.dom.contains(e.target as Node) || !isSendShortcut(e.nativeEvent)) return;
        e.preventDefault();
        e.stopPropagation();
        setTimeout(() => sendNow.current());
      }}
      onKeyDown={(e) => {
        if (keyboardFix && editor && isKeyboardFixShortcut(e.nativeEvent) && editor.view.dom.contains(e.target as Node)) {
          e.preventDefault();
          fixKeyboardLayout(editor);
          return;
        }
        // 只认面板里的按键: 弹窗经 portal 渲染, React 事件也会冒泡到这里。
        if (!isSendShortcut(e.nativeEvent) || !rootRef.current?.contains(e.target as Node)) return;
        e.preventDefault();
        // 收件人框会在同一次 Enter 里确认还没敲完的地址, 等它的状态更新后再取最新的 checks / send。
        setTimeout(() => sendNow.current());
      }}
    >
      {dragging && (
        <div className="border-accent bg-card/90 text-accent pointer-events-none absolute inset-2 z-40 flex items-center justify-center rounded-md border-2 border-dashed text-sm font-medium">
          {t("松开即可添加为附件")}</div>
      )}
      {mobile ? (
        <header className={cn(MOBILE_BAR, "pr-3")}>
          <BarButton icon={X} label={t("关闭")} onClick={close} />
          <h2 className="min-w-0 flex-1 truncate text-lg font-semibold">{title}</h2>
          {sendButtons}
        </header>
      ) : (
      <header className={`${MAIL_TOOLBAR_ROW} gap-2 px-3`}>
        <Button variant="ghost" size="icon" className="size-8" aria-label={t("关闭")} onClick={close}>
          <X className="size-4" />
        </Button>
        <h2 className="flex-1 text-base font-semibold">{title}</h2>
        {sourcePanel && (
          <Button
            variant="ghost"
            size="sm"
            className="text-muted-foreground h-8"
            aria-pressed={sourcePanel.open}
            title={sourcePanel.open ? t("隐藏原邮件") : t("在左侧显示原邮件")}
            onClick={sourcePanel.onToggle}
          >
            {sourcePanel.open ? <PanelLeftClose className="size-4" /> : <PanelLeftOpen className="size-4" />}
            {t("原邮件")}
          </Button>
        )}
        {onPopOut && (
          <Button variant="ghost" size="sm" className="text-muted-foreground h-8" disabled={sending || uploading} onClick={popOut}>
            <SquareArrowOutUpRight className="size-4" />
            {t("在新窗口中打开")}
          </Button>
        )}
      </header>
      )}

      <div className={mobile ? "flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain" : "contents"}>
      <div className="border-border flex shrink-0 flex-col border-b text-sm">
        <Field label={t("发件人")}>
          {groups.length > 1 ? (
            <Select value={identityId ? `${sendAccount}/${identityId}` : ""} onValueChange={chooseIdentity} disabled={uploading || embedding || sending}>
              <SelectTrigger aria-label={t("发件人")} className="-ml-2.5 min-w-0 flex-1 border-transparent dark:bg-transparent">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {groups.map((g) => (
                  <SelectGroup key={g.accountId}>
                    <SelectLabel className="text-muted-foreground truncate text-xs">{groupLabel(g)}</SelectLabel>
                    {g.identities.map((i) => (
                      <SelectItem key={i.id} value={`${g.accountId}/${i.id}`}>
                        {fromLabel(i)}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <OptionSelect
              value={identityId}
              onChange={(v) => {
                setIdentityId(v);
                markDirty();
              }}
              options={identities.map((i) => [i.id, fromLabel(i)] as const)}
              className="-ml-2.5 flex-1 border-transparent dark:bg-transparent"
              aria-label={t("发件人")}
            />
          )}
        </Field>
        <Field
          label={t("收件人")}
          extra={
            <div className="flex gap-1">
              {!showCc && (
                <button type="button" className="text-muted-foreground hover:text-foreground px-1 text-xs max-md:h-11 max-md:px-2 max-md:text-sm" onClick={() => setShowCc(true)}>
                  {t("抄送")}</button>
              )}
              {!showBcc && (
                <button type="button" className="text-muted-foreground hover:text-foreground px-1 text-xs max-md:h-11 max-md:px-2 max-md:text-sm" onClick={() => setShowBcc(true)}>
                  {t("密送")}</button>
              )}
            </div>
          }
        >
          <RecipientInput
            value={to}
            onChange={(v) => (setTo(v), markDirty())}
            placeholder={t("收件人")}
            label={t("收件人")}
            bare
            autoFocus={initialFocus === "to"}
          />
        </Field>
        {showCc && (
          <Field label={t("抄送")}>
            <RecipientInput value={cc} onChange={(v) => (setCc(v), markDirty())} placeholder={t("抄送")} label={t("抄送")} bare />
          </Field>
        )}
        {showBcc && (
          <Field label={t("密送")}>
            <RecipientInput value={bcc} onChange={(v) => (setBcc(v), markDirty())} placeholder={t("密送")} label={t("密送")} bare />
          </Field>
        )}
        <Field label={t("主题")}>
          <input
            value={subject}
            onChange={(e) => {
              setSubject(e.target.value);
              markDirty();
            }}
            placeholder={t("主题")}
            autoFocus={initialFocus === "subject"}
            className="placeholder:text-muted-foreground h-9 max-md:h-11 min-w-0 flex-1 bg-transparent outline-none"
            aria-label={t("主题")}
          />
        </Field>
      </div>

      <div className={mobile ? "flex-1" : "min-h-0 flex-1 overflow-hidden"}>
        <div className={mobile ? "flex min-h-full flex-col" : "czl-scroll flex h-full flex-col overflow-y-auto"}>
          <RichEditor
            content={draft.html}
            placeholder={t("正文")}
            className="shrink-0"
            stickyToolbar
            resolveImageSrc={inlineImages.resolveSrc}
            onReady={(e) => {
              editorRef.current = e;
              setEditor(e);
            }}
            autoFocus={initialFocus === "body"}
            onChange={(v) => {
              setHtml(v);
              markDirty();
            }}
            toolbarExtra={
              <>
                {keyboardFix && <KeyboardFixButton editor={editor} />}
                {editor && spell.settings && <SpellLanguageButton editor={editor} settings={spell.settings} />}
                {aiMenu}
              </>
            }
          />
          {editor && spell.settings && spell.menu && <SpellMenu editor={editor} request={spell.menu} settings={spell.settings} onClose={spell.closeMenu} />}

          {keyboardFix && <KeyboardFixHint editor={editor} />}

          {aiPanel && (
            <div className="border-border bg-secondary mx-4 mb-3 flex flex-col gap-2 rounded-md border p-3">
              <div className="flex items-center gap-2 text-sm font-medium">
                <Sparkles className="size-4" />
                {aiPanel.title}
                {aiPanel.running && <Loader2 className="text-muted-foreground size-3.5 animate-spin" />}
              </div>
              <p className="max-h-72 overflow-y-auto text-sm leading-relaxed whitespace-pre-wrap select-text">
                {aiPanel.text || t("正在生成…")}
              </p>
              <div className="flex justify-end gap-2">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    aiAbort.current?.abort();
                    setAIPanel(null);
                  }}
                >
                  {aiPanel.running ? t("停止") : t("放弃")}
                </Button>
                <Button variant="outline" size="sm" disabled={aiPanel.running || !aiPanel.text} onClick={() => applyAI("insert")}>
                  {t("插入到光标处")}</Button>
                <Button size="sm" disabled={aiPanel.running || !aiPanel.text} onClick={() => applyAI("replace")}>
                  {t("替换正文")}</Button>
              </div>
            </div>
          )}

          <SignaturePreview html={signatureHtml} separator={separator} override={sigOverride} />
          {quoteHtml && (
            <details className="text-muted-foreground px-4 pb-4 text-sm">
              <summary className="cursor-pointer select-none">
                {t("显示引用的原邮件")}
                {/* 摘要里的按钮: 阻止默认行为, 点它不展开 / 收起引用。 */}
                <span className="ml-2 inline-flex gap-0.5 align-middle">
                  <QuoteAction label={t("编辑引用")} onClick={() => setQuoteEditing(true)}>
                    <Pencil />
                  </QuoteAction>
                  <QuoteAction label={t("删除引用")} onClick={removeQuote}>
                    <Trash2 />
                  </QuoteAction>
                </span>
              </summary>
              <div className="czl-signature mt-2" dangerouslySetInnerHTML={{ __html: quotePreview }} />
            </details>
          )}
        </div>
      </div>
      </div>

      {attachments.length > 0 && (
        <ul className={cn("border-border flex shrink-0 gap-2 border-t px-4 py-2", mobile ? "overflow-x-auto [&>li]:shrink-0" : "flex-wrap")}>
          {attachments.map((a) => {
            const { icon: Icon, className: iconClass } = fileIcon(a.name, a.type);
            return (
            <li key={a.blobId} className="border-border bg-card flex items-center gap-2 rounded-md border py-1 pr-1 pl-2.5 text-sm">
              <Icon className={cn("size-3.5 shrink-0", iconClass)} />
              <span className="max-w-48 truncate" title={a.name}>
                {a.name}
              </span>
              <span className="text-muted-foreground text-xs tabular-nums">{fileSize(a.size)}</span>
              <Button
                variant="ghost"
                size="icon"
                className="size-6"
                aria-label={t("移除 {0}", a.name)}
                onClick={() => {
                  setAttachments((prev) => prev.filter((x) => x.blobId !== a.blobId));
                  markDirty();
                }}
              >
                <X className="size-3.5" />
              </Button>
            </li>
            );
          })}
        </ul>
      )}

      {mobile ? (
        <ActionBar label={t("写信操作")}>
          <ActionButton icon={uploading ? SpinningLoader : Paperclip} label={uploading ? t("上传中") : t("附件")} onClick={addAttachments} disabled={uploading} />
          {signatureMenu(<ActionButton icon={Signature} label={t("签名")} />)}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <ActionButton icon={FileText} label={t("模板")} />
            </DropdownMenuTrigger>
            <DropdownMenuContent>{templateItems}</DropdownMenuContent>
          </DropdownMenu>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <ActionButton icon={Ellipsis} label={t("更多")} />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem onSelect={() => setPreviewHtml(buildRequest().htmlBody)}>
                <Eye />
                {t("预览发出的邮件")}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuCheckboxItem checked={receipt} onCheckedChange={(on) => (setReceipt(on), markDirty())}>
                <MailCheck />
                {t("请求已读回执")}
              </DropdownMenuCheckboxItem>
              {canSign && (
                <DropdownMenuCheckboxItem checked={sign} onCheckedChange={(on) => identity && setSignChoice({ email: identity.email, on })}>
                  <ShieldCheck />
                  {t("加数字签名")}
                </DropdownMenuCheckboxItem>
              )}
              <DropdownMenuCheckboxItem checked={separately} onCheckedChange={setSeparately}>
                <Users />
                {t("分开发送")}
              </DropdownMenuCheckboxItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem variant="destructive" onSelect={discard} disabled={sending}>
                <Trash2 />
                {t("丢弃")}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </ActionBar>
      ) : (
      <footer className="border-border flex shrink-0 flex-wrap items-center justify-end gap-1 border-t px-3 py-2">
        <IconBtn label={uploading ? t("上传中") : t("添加附件")} onClick={addAttachments} disabled={uploading}>
          {uploading ? <Loader2 className="animate-spin" /> : <Paperclip />}
        </IconBtn>
        {signatureMenu()}
        <DropdownMenu>
          <Tooltip>
            <TooltipTrigger asChild>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon" className="size-8" aria-label={t("使用模板")}>
                  <FileText className="size-4" />
                </Button>
              </DropdownMenuTrigger>
            </TooltipTrigger>
            <TooltipContent>{t("使用模板")}</TooltipContent>
          </Tooltip>
          <DropdownMenuContent align="start" className="max-h-80 w-56 overflow-y-auto">
            {templateItems}
          </DropdownMenuContent>
        </DropdownMenu>
        {/* 左边往信里加东西, 右边是这封信的发送选项 (开关, 打开时高亮)。 */}
        <div aria-hidden className="bg-border mx-1 h-4 w-px" />
        <IconBtn label={receipt ? t("已请求已读回执") : t("请求已读回执")} active={receipt} onClick={() => (setReceipt(!receipt), markDirty())}>
          <MailCheck />
        </IconBtn>
        {canSign && (
          <IconBtn label={sign ? t("加数字签名：这封邮件将带数字签名") : t("加数字签名")} active={sign} onClick={() => identity && setSignChoice({ email: identity.email, on: !sign })}>
            <ShieldCheck />
          </IconBtn>
        )}
        <IconBtn
          label={separately ? t("分开发送：每位收件人单独收到一封") : t("分开发送")}
          active={separately}
          onClick={() => setSeparately(!separately)}
        >
          <Users />
        </IconBtn>

        <div className="flex-1" />
        {/* 预览是发送前最后看一眼, 与丢弃 / 发送放一组; 底栏窄时这一组整体换到下一行, 不会拆开。 */}
        <div className="flex items-center gap-1">
        <IconBtn label={t("预览发出的邮件")} onClick={() => setPreviewHtml(buildRequest().htmlBody)}>
          <Eye />
        </IconBtn>
        <Button variant="ghost" size="sm" onClick={discard} disabled={sending}>
          {t("丢弃")}</Button>
        {sendButtons}
        </div>
      </footer>
      )}

      <Dialog open={scheduleOpen} onOpenChange={setScheduleOpen}>
        <DialogContent className="sm:max-w-sm" onEscapeKeyDown={keepDialogOnEscape}>
          <DialogHeader>
            <DialogTitle>{t("定时发送")}</DialogTitle>
          </DialogHeader>
          <div className="flex gap-2">
            <DateInput value={scheduleDay} onChange={setScheduleDay} aria-label={t("日期")} />
            <TimeInput className="w-24" value={scheduleTime} onChange={setScheduleTime} />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setScheduleOpen(false)}>
              {t("取消")}</Button>
            <Button
              disabled={!scheduleAt}
              onClick={() => {
                if (blockOnInvalidField()) return;
                setScheduleOpen(false);
                schedule(new Date(scheduleAt));
              }}
            >
              {t("安排发送")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {quoteEditing && (
        <QuoteDialog
          quoteHtml={quoteHtml}
          accountId={sendAccount}
          inlineParts={inlineParts}
          onClose={() => setQuoteEditing(false)}
          onSave={(next) => {
            setQuoteEditing(false);
            setQuoteHtml(next);
            markDirty();
          }}
        />
      )}

      <Dialog open={replyIntentOpen} onOpenChange={setReplyIntentOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{t("让 AI 帮我回复")}</DialogTitle>
          </DialogHeader>
          <Textarea
            autoFocus
            rows={4}
            value={intent}
            onChange={(e) => setIntent(e.target.value)}
            placeholder={t("想怎么回复？例如：同意报价，但希望下周三前发货，并确认发票抬头")}
          />
          <DialogFooter>
            <Button variant="outline" onClick={() => setReplyIntentOpen(false)}>
              {t("取消")}</Button>
            <Button
              onClick={() => {
                setReplyIntentOpen(false);
                if (draft.replyTo) {
                  runAITask(t("AI 回复草稿"), main.AIRequest.createFrom({ kind: "reply", accountId: draft.replyTo.accountId, emailId: draft.replyTo.emailId, text: intent }));
                }
              }}
            >
              <Sparkles className="size-4" />
              {t("生成")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <SendPreviewDialog
        open={previewHtml !== null}
        onOpenChange={(open) => !open && setPreviewHtml(null)}
        html={previewHtml ?? ""}
        inlineImages={previewImages}
        from={identity ? fromLabel(identity) : ""}
        to={to}
        cc={cc}
        bcc={bcc}
        subject={subject}
        attachments={attachments.map((a) => a.name)}
      />

      <AlertDialog open={confirm !== null} onOpenChange={(o) => !o && setConfirm(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("发送前确认")}</AlertDialogTitle>
            <AlertDialogDescription>{confirm?.message}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("返回修改")}</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                const next = confirm?.proceed;
                setConfirm(null);
                next?.();
              }}
            >
              {t("仍然发送")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

function SpinningLoader({ className }: { className?: string }) {
  return <Loader2 className={cn(className, "animate-spin")} />;
}

function Field({ label, extra, children }: { label: string; extra?: React.ReactNode; children: React.ReactNode }) {
  useI18n();
  return (
    <div className="border-border flex items-center gap-3 border-b px-4 last:border-b-0">
      <span className="text-muted-foreground w-12 shrink-0 text-sm">{label}</span>
      <div className="flex min-w-0 flex-1 items-center">{children}</div>
      {extra}
    </div>
  );
}


function IconBtn({
  label,
  active,
  disabled,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  useI18n();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon"
          aria-label={label}
          aria-pressed={active}
          disabled={disabled}
          onClick={onClick}
          className={cn("size-8 [&_svg]:size-4", active && "bg-muted text-accent")}
        >
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

/** 引用摘要行里的小按钮。在 <summary> 里, 所以要阻止默认行为, 否则点按钮会同时展开 / 收起引用。 */
function QuoteAction({ label, onClick, children }: { label: string; onClick: () => void; children: React.ReactNode }) {
  useI18n();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon"
          aria-label={label}
          className="size-6 [&_svg]:size-3.5"
          onClick={(e) => {
            e.preventDefault();
            onClick();
          }}
        >
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

function schedulePresets(): { label: string; date: Date }[] {
  const now = new Date();
  const at = (days: number, hour: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() + days, hour, 0);
  const nextMonday = (8 - now.getDay()) % 7 || 7;
  const list = [
    { label: t("明天上午"), date: at(1, 8) },
    { label: t("明天下午"), date: at(1, 13) },
    { label: t("下周一上午"), date: at(nextMonday, 8) },
  ];
  if (now.getHours() < 17) list.unshift({ label: t("今天傍晚"), date: at(0, 18) });
  return list;
}

/** 去掉地址栏里属于 drop 的地址(小写), 其余按原写法保留。 */
function withoutAddresses(input: string, drop: Set<string>): string {
  return input
    .split(/[,;，；]/)
    .map((part) => part.trim())
    .filter((part) => {
      const email = parseAddresses(part)[0]?.email?.toLowerCase();
      return !email || !drop.has(email);
    })
    .join(", ");
}

/**
 * 解析收件人输入。
 *
 * 支持 `姓名 <addr@example.com>` 与裸地址两种写法，用逗号或分号分隔 ——
 * 用户从别处复制过来的地址串通常是这两种形态之一。
 */
export function parseAddresses(input: string): Address[] {
  return input
    .split(/[,;，；]/)
    .map((part) => part.trim())
    .filter(Boolean)
    .map((part) => {
      const match = part.match(/^(.*?)\s*<([^>]+)>$/);
      if (match) {
        return { name: match[1].replace(/^["']|["']$/g, "").trim(), email: match[2].trim() };
      }
      return { name: "", email: part };
    })
    .filter((a) => a.email.includes("@"));
}
