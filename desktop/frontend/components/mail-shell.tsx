"use client";

import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  Archive,
  ArrowUpToLine,
  Download,
  FolderInput,
  Forward,
  Funnel,
  List as ListIcon,
  Loader2,
  MailOpen,
  MessagesSquare,
  MoreHorizontal,
  Mail as MailIcon,
  PenSquare,
  RefreshCw,
  Search,
  ShieldAlert,
  Star,
  Trash2,
  X,
} from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Checkbox } from "@/components/ui/checkbox";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { ScrollArea } from "@/components/ui/scroll-area";
import { ComposePane, type ComposeDraft } from "@/components/compose/compose-pane";
import { EmailContextMenu, type EmailMenuActions } from "@/components/email-context-menu";
import { EmailList, type ListNav, type NavTarget } from "@/components/email-list";
import { EmailView } from "@/components/email-view";
import { MobilePage } from "@/components/mobile-page";
import { MobileEmailList } from "@/components/mobile-mail/mobile-email-list";
import { MobileListHeader } from "@/components/mobile-mail/mobile-list-header";
import { MobileSelectionBar } from "@/components/mobile-mail/mobile-selection-bar";
import { MailSidebar, UNIFIED_UNREAD } from "@/components/mail-sidebar";
import { isMixedView, isUnreadOnlyView, smartIdOf, splitViewAccount, useSmartFolders } from "@/lib/smart-folders";
import { MailEmptyState } from "@/components/mail-empty-state";
import { MailSyncState } from "@/components/mail-sync-state";
import { UpstreamState } from "@/components/upstream-status";
import { upstreamOK } from "@/lib/upstream";
import { accountColor, accountName, useAccountLooks } from "@/lib/account-looks";
import { defaultComposeAccount } from "@/lib/account-features";
import {
  MessageMarksContext,
  nextTaskFlag,
  taskFlagPatch,
  taskFlagState,
  useMessageMarksState,
  type TaskFlagState,
} from "@/lib/message-tags";
import { useFavoriteFolders } from "@/lib/favorite-folders";
import {
  EMPTY_FILTERS,
  activeFilterCount,
  defaultSearchScope,
  effectiveSearchScope,
  filterConditions,
  searchScope as storedSearchScope,
  setSearchScope,
  subscribeSearchScope,
  type SearchFilters,
} from "@/lib/search-scope";
import { SearchFilterPanel } from "@/components/search-filter-panel";
import { mailboxLabel } from "@/components/mailbox-tree";
import { PaneLayout, type MobilePane } from "@/components/pane-layout";
import { MAIL_SIDEBAR_ROW_HEIGHT, MAIL_TOOLBAR_ROW } from "@/lib/mail-toolbar-layout";
import { useCompact } from "@/lib/use-compact";
import { ShortcutsDialog } from "@/components/shortcuts-dialog";
import { threadKey, threadRows } from "@/lib/thread-rows";
import { useConversationView } from "@/lib/conversation-view";
import { SourceDialog } from "@/components/source-dialog";
import { TaskFlagItems, type ToolbarActions } from "@/components/email-toolbar";
import { UserMenu } from "@/components/user-menu";
import {
  Events,
  api,
  errorMessage,
  onEvent,
  type Account,
  type EmailDetail,
  type EmailPlacement,
  type EmailSummary,
  type MailSyncStatus,
  type Mailbox,
  type UploadedAttachment,
} from "@/lib/api";
import { main } from "@/wailsjs/go/models";
import { displayAddressList, fullDate } from "@/lib/format";
import { printEmail } from "@/lib/print";
import { useAppearance } from "@/lib/theme";
import { listen, send, takePendingFileEmail, takePendingOpenEmail } from "@/lib/app-bus";
import { planOpenEmail, type OpenPlan } from "@/lib/open-email";
import { escapeHtml, splitDraftHtml, textToEditorHtml, textToHtml } from "@/lib/html";
import { emailKey, groupByAccount, parseEmailKey } from "@/lib/email-key";
import { warmEmails } from "@/lib/email-cache";
import { cachedList, rememberList } from "@/lib/list-cache";
import { beginDraftIntent } from "@/lib/draft-transition";
import {
  DraftWindows,
  MAIN_WINDOW,
  announceDraftWindow,
  announceDraftWindowClosed,
  canOpenWindows,
  focusDraftWindow,
  onWindowMessage,
  openDraftWindow,
  openMessageWindow,
  putDraftHandoff,
  queryDraftWindows,
} from "@/lib/popout";
import { cn } from "@/lib/utils";
import { formatKey, shortcutActionOf, useShortcuts, type ShortcutAction } from "@/lib/shortcuts";
import { clearSessionCaches } from "@/lib/session-caches";

const PAGE_SIZE = 50;

// 列表里装的是搜索结果时的 listView (文件夹视图的键都带 "|")。
const SEARCH_VIEW = "search";

// 定位一封邮件时最多加载多少封。再深就不值得了: 每 200 封一次查询,
// 列表也长到滚动条没有意义, 这时只打开邮件、不强求列表停在它上面。
const LOCATE_LIMIT = 2000;

/** 为了让第 index 封出现在列表里, 需要加载的封数(按整页取, 免得刚好停在页边)。 */
function locateDepth(index: number): number {
  return Math.min(LOCATE_LIMIT, (Math.floor(index / PAGE_SIZE) + 1) * PAGE_SIZE);
}

/** 一次邮件操作, 见 mutate。 */
interface Mutation {
  keys: string[];
  op: (accountId: string, ids: string[]) => Promise<unknown>;
  remove?: boolean;
  /**
   * patch 之后邮件不再符合当前视图的条件 (在「未读」里标为已读): 像 remove 一样离开列表、选中跳到下一封,
   * 但邮件还在原来的文件夹里, 撤销按 patch 改回。
   */
  leave?: boolean;
  patch?: Partial<EmailSummary>;
  done?: string;
  /** 能否撤销, 默认能。彻底删除、打开邮件时自动标为已读传 false。 */
  undoable?: boolean;
}

/** 可撤销的一步。trigger 来自 Ctrl+Z 或提示里的「撤销」按钮, 只生效一次。 */
interface UndoEntry {
  trigger: () => void;
}

/** 带「撤销」按钮的提示多停留一会儿, 来得及点。 */
const UNDO_TOAST_MS = 8000;

const PATCH_FIELDS = ["isUnread", "isFlagged", "isCompleted", "isPinned"] as const;

/**
 * patch 生效前各封的原值, 按原值分组: 键是原值的 JSON, 值是这一组的邮件键。
 * 列表里没有的(展开会话里别的文件夹的)取阅读栏的详情, 都没有就当是与 patch 相反的值。
 * 原值与 patch 相同的邮件不会变化, 不记。
 */
function previousValues(
  keys: string[],
  patch: Partial<EmailSummary>,
  list: EmailSummary[],
  shown: EmailSummary | null,
): Map<string, string[]> {
  const byKey = new Map(list.map((e) => [emailKey(e), e]));
  const out = new Map<string, string[]>();
  for (const key of keys) {
    const e = byKey.get(key) ?? (shown && emailKey(shown) === key ? shown : undefined);
    const old: Partial<Record<(typeof PATCH_FIELDS)[number], boolean>> = {};
    let changes = false;
    for (const f of PATCH_FIELDS) {
      const v = patch[f];
      if (v === undefined) continue;
      old[f] = e ? e[f] : !v;
      if (old[f] !== v) changes = true;
    }
    if (!changes) continue;
    const sig = JSON.stringify(old);
    out.set(sig, [...(out.get(sig) ?? []), key]);
  }
  return out;
}

/** 把 patch(已读、星标、待办旗标、固定之一)提交到服务器。待办旗标的 patch 总是同时带 isFlagged 与 isCompleted。 */
function patchOp(accountId: string, ids: string[], patch: Partial<EmailSummary>): Promise<unknown> {
  if (patch.isUnread !== undefined) return api.markRead(accountId, ids, !patch.isUnread);
  if (patch.isCompleted !== undefined) {
    return api.setTaskFlag(accountId, ids, patch.isCompleted ? "completed" : patch.isFlagged ? "flagged" : "none");
  }
  if (patch.isFlagged !== undefined) return api.markFlagged(accountId, ids, patch.isFlagged);
  if (patch.isPinned !== undefined) return api.setPinned(accountId, ids, patch.isPinned);
  return Promise.resolve();
}

export function MailShell({ active, onSignedOut }: { active: boolean; onSignedOut: () => void }) {
  useI18n();
  const { bodyMode, bodyAppearance, setBodyAppearance } = useAppearance();

  const [username, setUsername] = useState("");
  const [accounts, setAccounts] = useState<Account[]>([]);
  const accountLooks = useAccountLooks();
  // 设置 → 写信里选的「全部账号」默认写信账号 (空为主登录)。
  const [composeDefault, setComposeDefault] = useState("");
  // 不并入「全部账号」的账号 (设置 → 账户)。
  const [unifiedExcluded, setUnifiedExcluded] = useState<string[]>([]);
  useEffect(() => {
    const load = () =>
      api
        .getSettings()
        .then((s) => {
          setComposeDefault(s?.defaultComposeAccount ?? "");
          setUnifiedExcluded(s?.unifiedExcludedAccounts ?? []);
        })
        .catch(() => {});
    load();
    return onEvent(Events.settingsChanged, load);
  }, []);
  const marks = useMessageMarksState();
  const favoriteFolders = useFavoriteFolders();
  const smartFolders = useSmartFolders();
  const [mailboxesByAccount, setMailboxesByAccount] = useState<Record<string, Mailbox[]>>({});
  const [accountId, setAccountId] = useState("");
  const [mailboxId, setMailboxId] = useState("");
  // 统一视图: 所有账号的同类文件夹(或全部未读)合成一个列表。值是文件夹类别、"unread" 或筛选文件夹 "smart:<id>",
  // 后面可接 "@<账号>" 只看一个账号 (见 lib/smart-folders); 空串表示在看 accountId/mailboxId 这个文件夹。
  const [unified, setUnified] = useState("");
  const [labelsByAccount, setLabelsByAccount] = useState<Record<string, string[]>>({});

  const [emails, setEmails] = useState<EmailSummary[]>([]);
  // 选中的邮件与多选一律用「账号/id」键(lib/email-key): 统一视图里各账号的邮件 id 可能重复。
  const [selectedKey, setSelectedKey] = useState("");
  // 多选的邮件; 切换文件夹或搜索时清空。
  const [checked, setChecked] = useState<Set<string>>(new Set());
  // 多选同 Windows 资源管理器 / Outlook: selAnchor 是区间的起点 (Ctrl+点击、Ctrl+空格时定下, 多选清空后作废),
  // selBase 是定下起点时的多选 (Ctrl+Shift 在它上面加区间); selCursor 是焦点行 (Shift/Ctrl+方向键走到的那一行,
  // 阅读栏不跟着换), at 记下当时选中的那封: 没有多选时选中换了, 焦点行回到选中的那封。
  const selAnchor = useRef("");
  const selBase = useRef<Set<string>>(new Set());
  const selCursor = useRef({ key: "", at: "" });
  useEffect(() => {
    if (checked.size === 0) selAnchor.current = "";
  }, [checked]);
  // 最近一次按下鼠标的位置: Ctrl+A、Home/End、PgUp/PgDn 只在列表里起作用, 点过阅读栏后不拦。
  const lastPointer = useRef<Element | null>(null);
  useEffect(() => {
    const onPointer = (e: PointerEvent) => {
      lastPointer.current = e.target instanceof Element ? e.target : null;
    };
    document.addEventListener("pointerdown", onPointer, true);
    return () => document.removeEventListener("pointerdown", onPointer, true);
  }, []);
  const [loading, setLoading] = useState(false);
  const [hasMore, setHasMore] = useState(true);
  const [revision, setRevision] = useState(0);

  const [query, setQuery] = useState("");
  const [searching, setSearching] = useState(false);
  // 本地结果已出、正在等服务端全文检索补齐。
  const [searchingServer, setSearchingServer] = useState(false);
  // 搜索面板 (搜索框右边的筛选按钮): 条件只在本次运行里有效, 范围存在这台机器上。
  const [filters, setFilters] = useState<SearchFilters>(EMPTY_FILTERS);
  const [filterOpen, setFilterOpen] = useState(false);
  const filterCount = activeFilterCount(filters);
  const searchScope = useSyncExternalStore(subscribeSearchScope, storedSearchScope, defaultSearchScope);
  const scopeKind = effectiveSearchScope(searchScope, unified);
  const conditions = useMemo(() => filterConditions(filters, marks.tags.map((tag) => tag.keyword)), [filters, marks.tags]);
  // 邮件列表滚离顶部后, 刷新按钮换成「回到顶部」。
  const listScrollRef = useRef<HTMLDivElement | null>(null);
  const setListScrollEl = useCallback((el: HTMLDivElement | null) => {
    listScrollRef.current = el;
  }, []);
  const [scrolledAway, setScrolledAway] = useState(false);
  const [syncing, setSyncing] = useState(false);
  // 连上后那一轮全账号同步的进度; 首次登录时据此把空列表显示成「正在同步」。
  const [syncStatus, setSyncStatus] = useState<MailSyncStatus | null>(null);
  const [retryingSync, setRetryingSync] = useState(false);
  const [draft, setDraftState] = useState<ComposeDraft | null>(null);
  // 每次打开写信面板都换一个 key, 让面板重新挂载而不是沿用上一封的状态。
  const [draftKey, setDraftKey] = useState(0);
  // 写信面板里正开着的那封, 供回复判断是不是已经在写这封的回复。
  const openDraft = useRef<ComposeDraft | null>(null);
  const intent = useRef(0);
  const leaveDraft = useRef<(() => Promise<boolean>) | null>(null);
  const commitDraft = useCallback((d: ComposeDraft | null) => {
    openDraft.current = d;
    setDraftState(d);
    if (d) setDraftKey((k) => k + 1);
  }, []);
  const setDraft = useCallback(async (d: ComposeDraft | null) => {
    const current = beginDraftIntent(intent);
    if (leaveDraft.current && !(await leaveDraft.current())) return false;
    if (!current()) return false;
    commitDraft(d);
    return true;
  }, [commitDraft]);
  // 双击列表里正开在写信面板里的那封草稿时, 由面板存好后挪到新窗口 (见 openInWindow)。
  const popOutDraft = useRef<(() => void) | null>(null);
  // 在新窗口中打开: 只有桌面壳有独立窗口。
  const [windows] = useState(canOpenWindows);
  // 正开在单独写信窗口里的草稿: 列表里再点它时把那个窗口置前, 不在写信面板里再开一份 (两处编辑会留下两封草稿)。
  const draftWindows = useRef(new DraftWindows());
  // 反过来, 写信面板里开着的草稿也报给别的窗口 (标签是主窗口): 阅读窗口里点回复时,
  // 未发送的回复正开在这里就把主窗口置前, 不在那个窗口里再开一份。ids 是这封草稿存过的全部 id。
  const paneDraft = useRef<{ accountId: string; ids: string[] } | null>(null);
  const announcePaneDraft = useCallback(() => {
    const d = paneDraft.current;
    if (d && d.accountId && d.ids.length) announceDraftWindow(MAIN_WINDOW, d.accountId, d.ids);
  }, []);
  const paneDraftSaved = useCallback(
    (saved: { accountId: string; draftId: string }) => {
      const d = paneDraft.current;
      if (!d) return;
      if (d.accountId !== saved.accountId) paneDraft.current = { accountId: saved.accountId, ids: [saved.draftId] };
      else if (!d.ids.includes(saved.draftId)) d.ids.push(saved.draftId);
      announcePaneDraft();
    },
    [announcePaneDraft],
  );
  useEffect(() => {
    if (!windows) return;
    const registry = draftWindows.current;
    const off = onWindowMessage((m) => {
      if (m.type === "draft-windows-query") announcePaneDraft();
      // 自己报的 (写信面板里的草稿) 不记: 在列表里再点它是照常在面板里打开。
      else if (!("label" in m) || m.label !== MAIN_WINDOW) registry.handle(m);
    });
    queryDraftWindows();
    return off;
  }, [windows, announcePaneDraft]);
  // 写信面板里的草稿换了 (打开、关闭、换一封): 重新报一次。
  useEffect(() => {
    if (!windows) return;
    const id = draft?.draftId ?? "";
    paneDraft.current = draft && id ? { accountId: draft.accountId ?? "", ids: [id] } : draft ? { accountId: draft.accountId ?? "", ids: [] } : null;
    if (paneDraft.current?.ids.length) announcePaneDraft();
    else announceDraftWindowClosed(MAIN_WINDOW);
  }, [windows, draft, announcePaneDraft]);
  // 写回复、转发时盖在侧栏与列表上对照的原邮件。从草稿箱续编的回复要按 In-Reply-To 找, 找到后记在这里 (按草稿对象区分)。
  const [foundSource, setFoundSource] = useState<{ draft: ComposeDraft; ref: EmailRef } | null>(null);
  const draftSource = draft
    ? (draft.replyTo ?? draft.forwardOf ?? (foundSource?.draft === draft ? foundSource.ref : undefined))
    : undefined;
  const [sourceOpen, setSourceOpen] = useState(readSourcePanel);
  const toggleSource = useCallback((open: boolean) => {
    setSourceOpen(open);
    writeSourcePanel(open);
  }, []);
  const [focusMode, setFocusMode] = useState(false);
  // 本地解析的 .eml (本机文件、邮件里的 .eml 附件), 显示在阅读栏; 见 rust-core/src/app/eml.rs。
  // back 是打开前列表里选中的邮件 (点了它的 .eml 附件), 关掉文件邮件后回到它。
  const [fileEmail, setFileEmail] = useState<{ detail: EmailDetail; name: string; back: string } | null>(null);
  // 窄屏下显示哪一栏。选中的邮件一变 (点了列表、通知或链接打开、删除后跳到下一封) 就进正文;
  // 返回列表时保留选中, 回来还能看到刚才那一行。用渲染期比较而不是 effect, 避免先闪一帧列表。
  const compact = useCompact();
  const [mobileView, setMobileView] = useState<MobilePane>("list");
  const [seenKey, setSeenKey] = useState(selectedKey);
  if (seenKey !== selectedKey) {
    setSeenKey(selectedKey);
    if (selectedKey) setMobileView("detail");
    // 本地 .eml 显示时列表里没有选中项; 选了别的邮件 (点列表、通知、链接) 就收起它。
    if (selectedKey && fileEmail) setFileEmail(null);
  }
  // 手机上写信是盖在上面的单独一页 (MobilePage), 下面仍是列表或正读着的邮件。
  const mobilePane: MobilePane = mobileView === "detail" && !selectedKey && !fileEmail ? "list" : mobileView;
  // 手机上删除、标为未读后回到列表: 退场动画期间阅读页仍显示刚才那封, 不换成空白。
  const [lastRead, setLastRead] = useState("");
  if (selectedKey && lastRead !== selectedKey) setLastRead(selectedKey);
  const readingKey = selectedKey || (compact ? lastRead : "");
  // 手机: 多选与搜索都换掉顶栏。多选可以一封都没勾 (从「更多 → 选择邮件」进来)。
  const [selectMode, setSelectMode] = useState(false);
  const selecting = compact && (selectMode || checked.size > 0);
  const [searchOpen, setSearchOpen] = useState(false);
  const compactRef = useRef(compact);
  useEffect(() => {
    compactRef.current = compact;
  }, [compact]);
  // 用户自己选过列表 (点侧栏、打开别处的邮件) 之后, 默认视图不再替他切。
  const pickedList = useRef(false);
  const [showShortcuts, setShowShortcuts] = useState(false);
  const [sourceTarget, setSourceTarget] = useState<{ accountId: string; emailId: string } | null>(null);

  // 当前打开的邮件，供键盘快捷键使用。
  const currentEmail = useRef<EmailDetail | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listNav = useRef<ListNav>(null);
  // 搜索框提示里显示「搜索」动作的第一个键位; 用户把键位删光时不带括号。
  const shortcuts = useShortcuts();
  const searchKey = shortcuts.search[0];
  const searchHint = searchKey ? formatKey(searchKey) : "";

  // 每次切换账号/邮箱都会重来一遍分页，用一个自增的令牌把过期请求的结果丢掉，
  // 否则慢的那次返回会覆盖快的那次，列表显示成上一个邮箱的内容。
  const loadToken = useRef(0);

  const mailboxes = useMemo(() => mailboxesByAccount[accountId] ?? [], [mailboxesByAccount, accountId]);
  const currentKind = unified
    ? isMixedView(unified)
      ? ""
      : unified
    : (mailboxes.find((m) => m.id === mailboxId)?.kind ?? "");
  const selected = parseEmailKey(selectedKey);
  // 只列未读的视图: 标为已读的邮件随之离开列表。搜索结果不按未读筛。
  // 搜索时看面板的「未读」; 范围是当前文件夹时视图自带的未读条件也算。
  const unreadOnly = searching
    ? filters.read === "unread" ||
      ((scopeKind === "folder" || scopeKind === "subfolders") && isUnreadOnlyView(unified, smartFolders.folders))
    : isUnreadOnlyView(unified, smartFolders.folders);
  // 新写的信从哪个账号发: 在看某个账号的文件夹时用它, 统一视图里用个人账号。
  // 按会话显示还是逐封显示 (设置 → 阅读里的默认, 列表上方的按钮只改这个文件夹); 草稿与定时发送总是逐封。
  const folderViewKey = unified ? `unified:${unified}` : accountId && mailboxId ? `${accountId}/${mailboxId}` : "";
  const { conversations, setConversations, dateGroups } = useConversationView(folderViewKey);
  const alwaysFlat = ["drafts", "scheduled"].includes(currentKind);
  const flatList = !conversations || (!searching && alwaysFlat);
  // 只看一个账号的统一视图 (按账号展开的行) 里用那个账号。
  const composeAccount = unified
    ? splitViewAccount(unified).account || defaultComposeAccount(accounts, composeDefault) || accountId
    : accountId;

  // 打开筛选文件夹时让服务器补齐本地缓存没有的旗标 / 标签邮件 (后端只在有这类条件时查); 补进来的经 mail:changed 重载。
  const openSmart = smartIdOf(unified);
  useEffect(() => {
    if (openSmart) api.refreshSmartFolder(openSmart).catch(() => {});
  }, [openSmart]);

  // 打开着的筛选文件夹被删掉了 (这里或别的设备上): 退回「未读」。
  useEffect(() => {
    const id = smartIdOf(unified);
    if (id && smartFolders.loaded && !smartFolders.folders.some((f) => f.id === id)) {
      // 只有一个账号时侧栏没有「未读」, 回到原来的文件夹。很少发生的纠正, 不值得把 unified 改成派生值。
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setUnified(accounts.length > 1 ? UNIFIED_UNREAD : "");
    }
  }, [unified, smartFolders, accounts.length]);

  /**
   * 列表里某个账号的邮件所在的文件夹: 文件夹视图是当前文件夹, 统一视图是该账号同类别的文件夹,
   * 未读视图没有单一的文件夹(返回空串)。用于调整侧栏未读数、「移动到」里排除当前文件夹。
   */
  const listBoxOf = useCallback(
    (acc: string) => {
      if (!unified) return acc === accountId ? mailboxId : "";
      if (isMixedView(unified)) return "";
      return mailboxesByAccount[acc]?.find((m) => m.kind === unified)?.id ?? "";
    },
    [unified, accountId, mailboxId, mailboxesByAccount],
  );

  /* ---------- 账号与邮箱 ---------- */

  const loadMailboxes = useCallback(async (account: string) => {
    if (!account) return [];
    try {
      const list = (await api.listMailboxes(account)) ?? [];
      setMailboxesByAccount((prev) => ({ ...prev, [account]: list }));
      return list;
    } catch (err) {
      toast.error(errorMessage(err));
      return [];
    }
  }, []);

  const loadAccounts = useCallback(async () => {
    try {
      const list = (await api.listAccounts()) ?? [];
      setAccounts(list);
      const all = await Promise.all(list.map((a) => loadMailboxes(a.id)));

      // 尚未选中文件夹时落到个人账号的收件箱; 有多个账号时打开的是统一视图的收件箱(侧栏的日常入口),
      // 个人收件箱仍记为当前文件夹, 写信账号等按它取。首次登录时缓存为空，
      // 这里第一次拿不到收件箱；引导同步完成后的变更事件会再调一次。
      setAccountId((curAcc) => {
        if (curAcc && list.some((a) => a.id === curAcc)) return curAcc;
        const idx = Math.max(
          0,
          list.findIndex((a) => a.isPersonal),
        );
        const inbox = all[idx]?.find((m) => m.kind === "inbox") ?? all[idx]?.[0];
        if (inbox) setMailboxId(inbox.id);
        if (inbox && list.length > 1 && all.some((boxes) => boxes.some((m) => m.kind === "inbox"))) {
          setUnified((cur) => cur || "inbox");
        }
        return inbox ? list[idx].id : "";
      });
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }, [loadMailboxes]);

  // 账号是陆续到的 (附加登录、共享账号晚一步): 第一次加载时只有一个账号就落在它的收件箱里, 之后不会再变,
  // 列表一直停在单个账号。多于一个账号且用户还没自己选过时换成全部账号的收件箱; 正开着邮件、写着信时等关掉再换。
  const idle = (compact ? mobilePane === "list" : !selectedKey) && !draft && !searching && checked.size === 0;
  useEffect(() => {
    if (!idle || unified || !accountId || pickedList.current || accounts.length < 2) return;
    if (!Object.values(mailboxesByAccount).some((boxes) => boxes.some((m) => m.kind === "inbox"))) return;
    // eslint-disable-next-line react-hooks/set-state-in-effect -- 账号到齐时纠正一次默认值, 不是派生状态。
    setUnified("inbox");
  }, [idle, unified, accountId, accounts.length, mailboxesByAccount]);

  useEffect(() => {
    loadAccounts();
    api
      .getSessionStatus()
      .then((s) => setUsername(s.username))
      .catch(() => {});
  }, [loadAccounts]);

  // 标签按账号各自一套; 统一视图里每封邮件用它所属账号的标签。
  useEffect(() => {
    let cancelled = false;
    Promise.all(accounts.map(async (a) => [a.id, (await api.listLabels(a.id).catch(() => [])) ?? []] as const)).then(
      (entries) => {
        if (!cancelled) setLabelsByAccount(Object.fromEntries(entries));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [accounts, revision]);

  /* ---------- 邮件列表 ---------- */

  // 乐观更新的覆盖层。删除、移动、标记等操作发出后界面立刻显示预期结果, 请求在后台完成;
  // 完成前任何一次重新加载(同步推送、翻页、搜索)的结果都要套上这层, 否则刚删掉的邮件会闪回来。
  // 条目按「账号/id」键记下操作序号, 同一封邮件连续操作时只由最后一次操作撤掉。
  const hiddenIds = useRef(new Map<string, number>());
  const patchedIds = useRef(new Map<string, { patch: Partial<EmailSummary>; seq: number }>());
  const mutationSeq = useRef(0);
  /** 阅读栏里被操作的那封所在会话, 移走它后选中该会话在列表里的行。 */
  const openThread = useRef<{ key: string; accountId: string; threadId: string } | null>(null);
  // 正在清空的文件夹(账号/文件夹): 后台逐批删除期间列表保持为空。
  const emptying = useRef(new Set<string>());
  /** 最近一次可撤销的邮件操作, Ctrl+Z 撤销它。只记一步, 与 Outlook 相同。 */
  const lastUndo = useRef<UndoEntry | null>(null);

  const overlay = useCallback((list: EmailSummary[]) => {
    const hidden = hiddenIds.current;
    const patched = patchedIds.current;
    if (hidden.size === 0 && patched.size === 0) return list;
    return list
      .filter((e) => !hidden.has(emailKey(e)))
      .map((e) => {
        const p = patched.get(emailKey(e));
        return p ? ({ ...e, ...p.patch } as EmailSummary) : e;
      });
  }, []);

  // 列表的最新值, 供乐观更新与静默刷新在回调里读取, 不必把 emails 列进依赖。
  const emailsRef = useRef(emails);
  // reload 定义在后面, 前面的 effect 经 ref 调它。
  const reloadRef = useRef(() => {});
  useEffect(() => {
    emailsRef.current = emails;
  }, [emails]);

  // 列表现在装的是哪个文件夹的邮件 (加载完成时记下)。切换文件夹的那一帧 emails 还是旧的,
  // 靠它区分, 免得把旧文件夹的列表记到新文件夹名下。
  const listView = useRef("");
  // 列表每次变化 (加载、乐观删除移动、标记) 都更新快照, 切回来时看到的是离开时的样子。
  useEffect(() => {
    const view = `${unified}|${accountId}|${mailboxId}`;
    if (listView.current === view && emails.length > 0) rememberList(view, emails, hasMore);
  }, [emails, hasMore, unified, accountId, mailboxId]);

  // 只列未读的视图里, 正打开的那封被标为已读 (打开时自动标记) 后, 重新加载的结果里就没有它了。
  // 把它留在原处直到选中移走 (同 Outlook、Gmail): 否则它在阅读时从列表里消失, 再按 ↓ 又从头开始。
  const keepState = useRef({ key: "", unreadOnly: false });
  useEffect(() => {
    const before = keepState.current;
    keepState.current = { key: selectedKey, unreadOnly };
    // 选中移走了: 留着的那封该离开列表, 重读一次 (下一封若被自动标为已读, 它的重读也会做到, 这里管不标记的情况)。
    if (!before.unreadOnly || !unreadOnly || !before.key || before.key === selectedKey) return;
    const left = emailsRef.current.find((e) => emailKey(e) === before.key);
    if (left && !left.isUnread) reloadRef.current();
  }, [selectedKey, unreadOnly]);
  /** 重新加载到的 list 里补上正打开的那封; view 是这次加载的视图, 列表里原来装的不是它时不补。 */
  const keepOpen = useCallback((list: EmailSummary[], view: string) => {
    const { key, unreadOnly: only } = keepState.current;
    if (!key || !only || listView.current !== view || hiddenIds.current.has(key)) return list;
    if (list.some((e) => emailKey(e) === key)) return list;
    const prev = emailsRef.current;
    const at = prev.findIndex((e) => emailKey(e) === key);
    // 只留本机已经标为已读的: 还是未读却不在结果里, 是在别处被删除或移走了。
    if (at < 0 || prev[at].isUnread) return list;
    // 放回原来的位置: 排在它后面、这次还在的第一封之前。
    const index = new Map(list.map((e, i) => [emailKey(e), i]));
    const after = prev.slice(at + 1).find((e) => index.has(emailKey(e)));
    const i = after ? index.get(emailKey(after))! : list.length;
    return [...list.slice(0, i), prev[at], ...list.slice(i)];
  }, []);

  // 当前视图的一页: 某个账号的文件夹, 或统一视图。
  const fetchPage = useCallback(
    (limit: number, offset: number) =>
      unified ? api.listUnified(unified, limit, offset) : api.listEmails(accountId, mailboxId, limit, offset),
    [unified, accountId, mailboxId],
  );

  const loadPage = useCallback(
    async (offset: number, token: number) => {
      if (!unified && (!accountId || !mailboxId)) return;
      if (!unified && emptying.current.has(`${accountId}/${mailboxId}`)) {
        setEmails([]);
        setHasMore(false);
        return;
      }
      setLoading(true);
      try {
        const page = await fetchPage(PAGE_SIZE, offset);
        if (token !== loadToken.current) return;
        const list = page ?? [];
        const view = `${unified}|${accountId}|${mailboxId}`;
        const shown = offset === 0 ? keepOpen(overlay(list), view) : overlay(list);
        listView.current = view;
        setEmails((prev) => {
          if (offset === 0) return shown;
          // 乐观移除的邮件让 offset 比服务端少算几封, 下一页开头可能与已有的重叠。
          const have = new Set(prev.map(emailKey));
          return [...prev, ...shown.filter((e) => !have.has(emailKey(e)))];
        });
        setHasMore(list.length === PAGE_SIZE);
      } catch (err) {
        if (token === loadToken.current) toast.error(errorMessage(err));
      } finally {
        if (token === loadToken.current) setLoading(false);
      }
    },
    [unified, accountId, mailboxId, fetchPage, overlay, keepOpen],
  );

  // 当前看的是哪个列表。撤销删除时只在同一个列表里把选中放回恢复的那封。
  const viewKey = `${unified}|${accountId}|${mailboxId}`;
  useLayoutEffect(() => () => { ++intent.current; }, [viewKey, active, selectedKey, query, conditions, scopeKind]);
  const viewRef = useRef(viewKey);
  useEffect(() => {
    viewRef.current = viewKey;
  }, [viewKey]);

  // 一次加载列表开头的 want 封并整段替换。
  // 静默刷新(同步推送、操作完成后)与定位到某封邮件都走这里: 前者不能只重载第一页,
  // 翻过几页后列表会缩回 50 封, 滚动位置跳动、触底又加载回来, 看起来连闪几下;
  // 也不显示加载骨架, 数据到了一次性替换。
  const loadPrefix = useCallback(
    async (token: number, want: number) => {
      if (!unified && (!accountId || !mailboxId)) return;
      if (!unified && emptying.current.has(`${accountId}/${mailboxId}`)) {
        setEmails([]);
        setHasMore(false);
        return;
      }
      const out: EmailSummary[] = [];
      try {
        // 后端单次最多 200 封。
        for (let off = 0; off < want; off += 200) {
          const n = Math.min(200, want - off);
          const page = (await fetchPage(n, off)) ?? [];
          if (token !== loadToken.current) return;
          out.push(...page);
          if (page.length < n) break;
        }
        const view = `${unified}|${accountId}|${mailboxId}`;
        const shown = keepOpen(overlay(out), view);
        listView.current = view;
        setEmails(shown);
        setHasMore(out.length >= want);
      } catch (err) {
        if (token === loadToken.current) toast.error(errorMessage(err));
      } finally {
        // 首屏加载途中被刷新顶替时, 由这里收起加载态。
        if (token === loadToken.current) setLoading(false);
      }
    },
    [unified, accountId, mailboxId, fetchPage, overlay, keepOpen],
  );

  // 定位到某封邮件后列表至少要加载这么深(切换文件夹时归零)。
  // 定位与"退出搜索/切文件夹后的重新加载"可能在同一轮里都发生, 没有这个下限,
  // 后者会把刚加载到第 N 页的列表缩回第一页, 要打开的邮件又不见了。
  const minDepth = useRef(0);

  const refreshLoaded = useCallback(
    (token: number) => loadPrefix(token, Math.max(PAGE_SIZE, emailsRef.current.length, minDepth.current)),
    [loadPrefix],
  );

  // 从通知、链接或其它模块打开某封邮件时, 切换账号/文件夹会触发下面的列表重置;
  // 先记下要打开的邮件与它在列表里的位置, 重置时选中它并加载到那一页。
  const pendingEmail = useRef<{ key: string; index: number } | null>(null);

  // openEmailIn 要等后端定位, 回来后按那时的最新状态决定怎么摆列表 (见 lib/open-email)。
  const openState = useRef({ unified, accountId, mailboxId, searching, mailboxesByAccount, accounts, unifiedExcluded });
  useEffect(() => {
    openState.current = { unified, accountId, mailboxId, searching, mailboxesByAccount, accounts, unifiedExcluded };
  });
  // 连着打开几封时只认最后一次。
  const openSeq = useRef(0);

  /**
   * 打开某封邮件, 并让列表停在能看见它的位置。
   *
   * 只设置选中 id 不够: 邮件可能在别的账号/文件夹, 或在当前文件夹里靠后、还没翻到那一页,
   * 列表就会停在原处, 看起来"打开了但找不到"。先问后端它在哪、排第几, 再切过去并把
   * 前面的页一并加载出来, 行渲染出来后 EmailList 自己滚过去。
   * 窄屏下直接进正文, 返回时落在这个已加载、已滚到它的列表上。
   */
  const openEmailIn = useCallback(
    async (acc: string, id: string) => {
      const seq = ++openSeq.current;
      const key = emailKey({ accountId: acc, id });
      const listed = () => emailsRef.current.some((e) => emailKey(e) === key);
      const before = openState.current;
      let plan: OpenPlan;
      if (before.unified && !before.searching && listed()) {
        plan = { kind: "select" };
      } else {
        const inFolder = !before.unified && acc === before.accountId;
        const [loc, fetched] = await Promise.all([
          api.locateEmail(acc, id, inFolder ? before.mailboxId : "").catch(() => null),
          // 冷启动时账号的文件夹可能还没取到 (附加登录的账号也可能是刚出现的)。
          openState.current.mailboxesByAccount[acc]?.length ? null : loadMailboxes(acc),
        ]);
        if (seq !== openSeq.current) return;
        const now = openState.current;
        plan = planOpenEmail({
          view: now,
          accountId: acc,
          listed: listed(),
          loaded: emailsRef.current.length,
          location: loc,
          mailboxes: fetched ?? now.mailboxesByAccount[acc] ?? [],
          unifiedHome: compactRef.current && now.accounts.length > 1 && !now.unifiedExcluded.includes(acc),
        });
      }
      switch (plan.kind) {
        case "select":
          setSelectedKey(key);
          // 选中没变 (这封本来就选着, 窄屏下停在列表) 时也要进正文。换了选中的由 seenKey 那里切过去。
          setMobileView("detail");
          return;
        case "exit-search":
          // 搜索结果不是文件夹列表, 要先退出搜索; 由下面的搜索 effect 接着加载并选中。
          pendingEmail.current = { key, index: plan.index };
          setQuery("");
          setFilters(EMPTY_FILTERS);
          return;
        case "load":
          loadToken.current += 1;
          minDepth.current = locateDepth(plan.index);
          loadPrefix(loadToken.current, minDepth.current);
          setSelectedKey(key);
          setMobileView("detail");
          return;
        case "home":
          if (openState.current.unified !== "inbox") {
            pendingEmail.current = { key, index: 0 };
            setUnified("inbox");
            return;
          }
          // 已经在这个列表: 搜索结果里打开的先退出搜索, 否则返回时看到的是旧的搜索结果。
          if (openState.current.searching) {
            pendingEmail.current = { key, index: 0 };
            setSearchOpen(false);
            setQuery("");
            setFilters(EMPTY_FILTERS);
            return;
          }
          setSelectedKey(key);
          setMobileView("detail");
          return;
        case "switch":
          pickedList.current = true;
          pendingEmail.current = { key, index: plan.index };
          setUnified("");
          setAccountId(plan.accountId);
          setMailboxId(plan.mailboxId);
          return;
      }
    },
    [loadPrefix, loadMailboxes],
  );

  useEffect(() => {
    if (!unified && !mailboxId) return;
    loadToken.current += 1;
    const pending = pendingEmail.current;
    pendingEmail.current = null;
    setEmails([]);
    setSelectedKey(pending?.key ?? "");
    if (pending) setMobileView("detail");
    setHasMore(true);
    setQuery("");
    setFilters(EMPTY_FILTERS);
    setChecked(new Set());
    setSelectMode(false);
    setSearchOpen(false);
    minDepth.current = pending ? locateDepth(pending.index) : 0;
    const cached = pending ? undefined : cachedList(`${unified}|${accountId}|${mailboxId}`);
    if (cached && !(!unified && emptying.current.has(`${accountId}/${mailboxId}`))) {
      // 看过的列表: 先摆出上次的内容, 再按同样的深度静默重读。
      listView.current = `${unified}|${accountId}|${mailboxId}`;
      setEmails(overlay(cached.emails));
      setHasMore(cached.hasMore);
      setLoading(false);
      loadPrefix(loadToken.current, Math.max(PAGE_SIZE, cached.emails.length));
    } else if (pending && pending.index >= PAGE_SIZE) {
      // 要打开的邮件不在第一页时一次加载到它所在的那一页。
      setLoading(true);
      loadPrefix(loadToken.current, minDepth.current);
    } else {
      loadPage(0, loadToken.current);
    }
  }, [unified, mailboxId, accountId, loadPage, loadPrefix, overlay]);

  // 操作(标记已读、移动、立即同步、导入)完成后才调用 reload, 那时用户可能已切到别的文件夹。
  // 经 ref 取最新的 refreshLoaded, 重新加载的总是正在看的列表; 用发起时的闭包会把旧文件夹
  // 加载回来, 而且令牌是新的, 覆盖掉刚切过去的列表。
  const refreshLoadedRef = useRef(refreshLoaded);
  useEffect(() => {
    refreshLoadedRef.current = refreshLoaded;
  }, [refreshLoaded]);

  // 正在搜索时由搜索 effect 设为「照原样再搜一遍」: 这时列表是搜索结果, 按文件夹重载会把结果冲掉。
  const searchAgain = useRef<(() => void) | null>(null);

  const reload = useCallback(() => {
    if (searchAgain.current) {
      searchAgain.current();
      return;
    }
    loadToken.current += 1;
    refreshLoadedRef.current(loadToken.current);
  }, []);
  useEffect(() => {
    reloadRef.current = reload;
  }, [reload]);

  // 预取当前邮件后面几封的正文, 按 j/↓ 翻下一封时不用等网络。
  // 统一视图里只预取与当前邮件同一账号的。
  useEffect(() => {
    if (!selectedKey) return;
    const idx = emails.findIndex((e) => emailKey(e) === selectedKey);
    if (idx < 0) return;
    const acc = emails[idx].accountId;
    const near = emails.slice(idx + 1, idx + 4);
    if (idx > 0) near.push(emails[idx - 1]);
    const ids = near.filter((e) => e.accountId === acc).map((e) => e.id);
    if (ids.length === 0) return;
    const t = setTimeout(() => api.prefetchBodies(acc, ids).catch(() => {}), 400);
    // 正文已在本机库的, 顺带把阅读栏快照备好 (lib/email-cache), 翻过去时不出骨架屏。
    const w = setTimeout(() => void warmEmails(acc, ids), 600);
    return () => {
      clearTimeout(t);
      clearTimeout(w);
    };
  }, [selectedKey, emails]);

  /* ---------- 后台同步事件 ---------- */

  useEffect(() => {
    const loadSyncStatus = () =>
      api
        .getMailSyncStatus()
        .then(setSyncStatus)
        .catch(() => {});
    loadSyncStatus();
    const offConnected = onEvent(Events.connected, () => {
      // 连上的可能是其余登录 (#15) 之一, 负载里的用户名不一定是主登录的: 菜单里始终显示主登录。
      api
        .getSessionStatus()
        .then((s) => setUsername(s.username))
        .catch(() => {});
      loadAccounts();
      loadSyncStatus();
    });
    const offSyncStatus = onEvent(Events.syncStatus, (s: MailSyncStatus) => setSyncStatus(s));
    // 运行中新共享过来或被撤销的邮箱: 重读账号与文件夹, 侧栏随之增减; 统一视图里可能有被撤销账号的邮件, 一并重载。
    const offAccounts = onEvent(Events.accountsChanged, () => {
      loadAccounts();
      if (unified) reload();
    });
    // 「并入全部账号」开关改了: 打开着的统一视图要换成新的账号范围。
    const offSettings = onEvent(Events.settingsChanged, () => {
      if (unified) reload();
    });

    const offChanged = onEvent(Events.mailChanged, (changed: string) => {
      // 手动同步、重试补上的账号不经过那一轮的进度事件, 这里顺带更新。
      loadSyncStatus();
      // 登录后第一轮同步到达时可能还没有选中任何文件夹。
      if (!unified && !mailboxId) {
        loadAccounts();
        return;
      }
      // 其它账号只刷新文件夹（未读数），不打断正在看的列表; 统一视图包含所有账号。
      loadMailboxes(changed);
      if (unified || changed === accountId) reload();
    });

    // 其它模块(通讯录、系统通知、链接)发来的「打开这封邮件」「给这个人写信」。
    // 订阅前就发出的请求留在 pending 里, 这里先取走。
    const pending = takePendingOpenEmail();
    if (pending) queueMicrotask(() => openEmailIn(pending.accountId, pending.emailId));
    const offBusOpen = listen("openEmail", ({ accountId: acc, emailId: id }) => {
      takePendingOpenEmail();
      openEmailIn(acc, id);
    });
    const offCompose = listen("compose", ({ to, cc, bcc, subject, body }) =>
      setDraft({ to, cc: cc ?? "", bcc: bcc ?? "", subject: subject ?? "", html: body ? textToEditorHtml(body) : "" }),
    );

    // 单独打开的邮件窗口、写信窗口里改了邮件 (lib/popout.ts): 同 mail:changed, 不等下一次同步。
    const offWindows = onWindowMessage((m) => {
      if (m.type !== "mail-changed") return;
      loadMailboxes(m.accountId);
      if (unified || m.accountId === accountId) reload();
    });

    return () => {
      offWindows();
      offConnected();
      offSyncStatus();
      offAccounts();
      offSettings();
      offChanged();
      offBusOpen();
      offCompose();
    };
  }, [unified, accountId, mailboxId, reload, loadAccounts, loadMailboxes, openEmailIn, setDraft]);

  /* ---------- 搜索 ---------- */

  useEffect(() => {
    const q = query.trim();
    if (!q && filterCount === 0) {
      searchAgain.current = null;
      if (searching) {
        setSearching(false);
        // 退出搜索是为了打开某封邮件时, 直接加载到它所在的那一页。
        const pending = pendingEmail.current;
        pendingEmail.current = null;
        if (pending) {
          loadToken.current += 1;
          setSelectedKey(pending.key);
          setMobileView("detail");
          setLoading(true);
          minDepth.current = locateDepth(pending.index);
          loadPrefix(loadToken.current, minDepth.current);
        } else {
          reload();
        }
      }
      return;
    }

    // 防抖：本地搜索很快，但每次按键重查仍会让长列表反复重排；服务端检索更不能每键一发。
    // 先出本地结果，再用服务端全文检索补上缓存之外的邮件（归档里的旧邮件多半不在本地）。
    // 范围与条件来自搜索面板, 条件可以单独搜 (不输文字); 统一视图里「当前文件夹」是视图里各账号的那些文件夹。
    const scope = {
      kind: scopeKind,
      view: unified,
      accountId: unified ? "" : accountId,
      mailboxId: unified ? "" : mailboxId,
      ...conditions,
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    // 本地结果已经摆出来了: 之后的刷新 (同步推送、操作完成后) 静默进行, 不显示骨架。
    let shown = false;
    const run = async () => {
      timer = undefined;
      loadToken.current += 1;
      const token = loadToken.current;
      const quiet = shown;
      setSearching(true);
      if (!quiet) {
        setLoading(true);
        try {
          const found = await api.searchEmailsScoped(scope, q, 100);
          if (token !== loadToken.current) return;
          // 搜索结果不是文件夹列表, 不记进列表缓存。
          listView.current = SEARCH_VIEW;
          setEmails(overlay(found ?? []));
          setHasMore(false);
          shown = true;
        } catch (err) {
          toast.error(errorMessage(err));
        } finally {
          if (token === loadToken.current) setLoading(false);
        }
        if (token !== loadToken.current) return;
        setSearchingServer(true);
      }
      try {
        // 已含本地结果; 刷新时也走它, 只在服务器上命中的那些才不会掉出列表。
        const merged = await api.searchEmailsScopedOnServer(scope, q, 100);
        if (token === loadToken.current) {
          const list = overlay(merged ?? []);
          // 只列未读时, 正打开着、刚标为已读的那封留在原处, 同未读视图。
          setEmails(quiet ? keepOpen(list, SEARCH_VIEW) : list);
          listView.current = SEARCH_VIEW;
          setHasMore(false);
          shown = true;
        }
      } catch {
        // 服务端检索只是补充，失败时保留本地结果。
      } finally {
        if (token === loadToken.current) setSearchingServer(false);
      }
    };
    const schedule = () => {
      timer ??= setTimeout(run, 300);
    };
    schedule();
    searchAgain.current = schedule;

    return () => {
      clearTimeout(timer);
      searchAgain.current = null;
    };
    // searching 由本 effect 自己设置，列进依赖会造成循环。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, conditions, filterCount, unified, accountId, mailboxId, scopeKind, reload, loadPrefix, overlay, keepOpen]);

  /* ---------- 操作 ---------- */

  const refreshCurrent = useCallback(() => {
    setRevision((r) => r + 1);
    reload();
  }, [reload]);

  /** 调整侧栏某个文件夹的未读数, 同步回来前先显示预期值。 */
  const adjustUnread = useCallback((acc: string, box: string, delta: number | "zero") => {
    if (delta === 0) return;
    setMailboxesByAccount((prev) => {
      const list = prev[acc];
      if (!list) return prev;
      return {
        ...prev,
        [acc]: list.map((m) =>
          m.id === box
            ? ({ ...m, unreadEmails: delta === "zero" ? 0 : Math.max(0, m.unreadEmails + delta) } as Mailbox)
            : m,
        ),
      };
    });
  }, []);

  // 撤销已读、星标时再走一次 mutate; 它在自己的回调里拿不到自身, 经 ref 取。
  const mutateRef = useRef<(m: Mutation) => void>(() => {});

  /**
   * 乐观执行一个邮件操作: 立刻按预期结果更新界面, 请求在后台提交。
   * keys 是「账号/id」键, 统一视图里可能跨账号, 按账号分组逐个提交 op。
   * remove 表示邮件会离开当前列表(删除、移动、归档、垃圾邮件), 选中的邮件随之跳到下一封;
   * patch 是对摘要字段的预期修改(已读、星标、固定)。
   * 失败时提示并重新加载, 界面回到服务器的真实状态。
   * 除非 undoable 为 false, 操作记作最近一步, Ctrl+Z 或提示里的「撤销」把它改回去。
   */
  const mutate = useCallback(
    (m: Mutation) => {
      const keys = m.keys;
      if (keys.length === 0) return;
      const keySet = new Set(keys);
      const groups = groupByAccount(keys);
      const seq = ++mutationSeq.current;
      const list = emailsRef.current;
      const inSet = (e: EmailSummary) => keySet.has(emailKey(e));
      const undoable = m.undoable !== false;
      const view = viewRef.current;
      let wasSelected = "";

      // 撤销已读、星标、固定要知道每封原来的值, 在乐观更新之前记下。
      const shown = currentEmail.current;
      const previous = undoable && m.patch ? previousValues(keys, m.patch, list, shown) : null;
      // 阅读栏里那封的详情不随已读变化重载; 快捷键「切换已读」要看它, 这里跟着改。
      if (m.patch?.isUnread !== undefined && shown && keySet.has(emailKey(shown))) {
        currentEmail.current = { ...shown, isUnread: m.patch.isUnread } as EmailDetail;
      }
      // 侧栏未读数按账号各调各的文件夹; 未读视图没有单一文件夹, 等操作完成后重读。
      const adjust = (count: (e: EmailSummary) => number) => {
        for (const acc of groups.keys()) {
          const box = listBoxOf(acc);
          if (!box) continue;
          adjustUnread(acc, box, list.filter((e) => e.accountId === acc && inSet(e)).reduce((n, e) => n + count(e), 0));
        }
      };

      if (m.remove || m.leave) {
        for (const key of keys) hiddenIds.current.set(key, seq);
        // leave 的未读数由下面的 patch 调整。
        if (m.remove) adjust((e) => (e.isUnread ? -1 : 0));
        // 阅读栏不突然变空: 选中的邮件被移走时, 跳到它后面(没有则前面)第一封没被移走的。
        setSelectedKey((cur) => {
          if (!keySet.has(cur)) return cur;
          wasSelected = cur;
          // 手机上列表与正文不同屏: 跳到下一封等于替用户打开了它 (还会标成已读), 回列表。
          if (compactRef.current) return "";
          const idx = list.findIndex((e) => emailKey(e) === cur);
          // 选中的是展开会话里不在本文件夹的一封(如已发送的回复): 列表里没有它, 回到代表该会话的行。
          if (idx < 0) {
            // 工具栏操作记在 openThread 里; 展开区里直接点删除或右键时没有记, 用阅读栏正开着的那封。
            const shown = currentEmail.current;
            const open =
              openThread.current?.key === cur
                ? openThread.current
                : shown && emailKey(shown) === cur
                  ? { key: cur, accountId: shown.accountId, threadId: shown.threadId }
                  : null;
            const head = open?.key === cur && open.threadId && list.find((e) => e.accountId === open.accountId && e.threadId === open.threadId && !inSet(e));
            return head ? emailKey(head) : "";
          }
          const after = list.slice(idx + 1).find((e) => !inSet(e));
          const before = list
            .slice(0, Math.max(0, idx))
            .reverse()
            .find((e) => !inSet(e));
          const next = after ?? before;
          return next ? emailKey(next) : "";
        });
        setEmails((prev) => prev.filter((e) => !inSet(e)));
        setChecked((prev) => {
          if (![...prev].some((key) => keySet.has(key))) return prev;
          return new Set([...prev].filter((key) => !keySet.has(key)));
        });
      }
      if (m.patch) {
        const patch = m.patch;
        if (patch.isUnread !== undefined) {
          adjust((e) => (e.isUnread === patch.isUnread ? 0 : patch.isUnread ? 1 : -1));
        }
        for (const key of keys) {
          patchedIds.current.set(key, { patch: { ...patchedIds.current.get(key)?.patch, ...patch }, seq });
        }
        setEmails((prev) => prev.map((e) => (inSet(e) ? ({ ...e, ...patch } as EmailSummary) : e)));
      }
      // 移动类操作撤销时要把邮件放回原处: 提交前先从本地缓存记下各封所在的文件夹。
      const placements = new Map<string, Promise<EmailPlacement[] | null>>();
      const accounts = [...groups.keys()];
      // 各账号分别提交、分别记成败: 统一视图里可能一个账号成功、另一个失败,
      // 撤销只能也只应改回成功的那几个账号。
      const results = Promise.allSettled(
        [...groups].map(async ([acc, ids]) => {
          if (undoable && m.remove) {
            const snap = api.emailPlacements(acc, ids).catch(() => null);
            placements.set(acc, snap);
            await snap;
          }
          await m.op(acc, ids);
        }),
      );
      const job = results.then((rs) => {
        const failed = rs.find((r): r is PromiseRejectedResult => r.status === "rejected");
        if (failed) throw failed.reason;
      });
      // 撤销要等原操作提交完, 否则两个请求可能颠倒顺序到达服务器。
      const succeededFor = (acc: string) => results.then((rs) => rs[accounts.indexOf(acc)]?.status === "fulfilled");

      /** 把移走的邮件放回原来的文件夹。 */
      const restore = async () => {
        // 原操作整体失败时界面已经回到服务器的真实状态, 没有可撤销的。
        const done = (await Promise.all(accounts.map(succeededFor))).some(Boolean);
        if (!done) return;
        try {
          let count = 0;
          await Promise.all(
            [...placements].map(async ([acc, snap]) => {
              if (!(await succeededFor(acc))) return;
              const places = await snap;
              if (!places?.length) return;
              await api.restoreEmails(acc, places);
              count += places.length;
            }),
          );
          if (count === 0) {
            toast.error(t("无法撤销"));
            return;
          }
          toast.success(t("已撤销"));
          // 还在原来的列表里时, 选中放回刚才那封。
          if (wasSelected && !compactRef.current && viewRef.current === view) setSelectedKey(wasSelected);
        } catch (err) {
          toast.error(errorMessage(err));
        } finally {
          for (const acc of placements.keys()) loadMailboxes(acc);
          reload();
        }
      };

      /** 已读、星标、固定改回原来的值, 界面照样乐观更新。 */
      const revert = () => {
        for (const [sig, group] of previous ?? []) {
          const old = JSON.parse(sig) as Partial<EmailSummary>;
          mutateRef.current({
            keys: group,
            patch: old,
            undoable: false,
            op: async (acc, ids) => {
              if (await succeededFor(acc)) await patchOp(acc, ids, old);
            },
          });
        }
        toast.success(t("已撤销"));
        // 离开了列表的 (「未读」里标为已读) 改回后重新列出, 选中放回刚才那封, 同撤销删除。
        if (m.leave && wasSelected && !compactRef.current && viewRef.current === view) setSelectedKey(wasSelected);
      };

      // 没有任何一封真正变化(如把已读的标为已读)时不记, 免得盖掉上一步真正的操作。
      let entry: UndoEntry | null = null;
      const toastId = `mail-op-${seq}`;
      if (undoable && (m.remove || (previous && previous.size > 0))) {
        let used = false;
        const e: UndoEntry = {
          trigger: () => {
            if (used) return;
            used = true;
            if (lastUndo.current === e) lastUndo.current = null;
            toast.dismiss(toastId);
            if (m.remove) void restore();
            else revert();
          },
        };
        lastUndo.current = e;
        entry = e;
      }
      if (m.done) {
        toast.success(m.done, {
          id: toastId,
          ...(entry && { duration: UNDO_TOAST_MS, action: { label: t("撤销"), onClick: entry.trigger } }),
        });
      }

      job
        .catch((err) => toast.error(errorMessage(err)))
        .finally(() => {
          for (const key of keys) {
            if (hiddenIds.current.get(key) === seq) hiddenIds.current.delete(key);
            if (patchedIds.current.get(key)?.seq === seq) patchedIds.current.delete(key);
          }
          // 成功时后端已同步完, 重新加载读到的就是结果; 失败时重新加载把界面恢复原样。
          for (const acc of groups.keys()) loadMailboxes(acc);
          // 阅读栏只显示星标; 已读、固定变化不重载正文, 否则打开未读邮件时正文会闪一下。
          if (m.patch?.isFlagged !== undefined) refreshCurrent();
          else reload();
        });
    },
    [listBoxOf, adjustUnread, loadMailboxes, reload, refreshCurrent],
  );
  useEffect(() => {
    mutateRef.current = mutate;
  }, [mutate]);

  /** Ctrl+Z: 撤销最近一次邮件操作。 */
  const undoLast = useCallback(() => lastUndo.current?.trigger(), []);

  const trashIds = useCallback(
    (keys: string[]) => {
      if (currentKind === "trash") {
        const what = keys.length > 1 ? t("选中的 {0} 封邮件", keys.length) : t("这封邮件");
        if (!window.confirm(t("彻底删除{0}？此操作无法撤销。", what))) return;
        mutate({ keys, remove: true, undoable: false, op: (acc, ids) => api.deleteEmails(acc, ids), done: t("已彻底删除") });
        return;
      }
      mutate({ keys, remove: true, op: (acc, ids) => api.trashEmails(acc, ids), done: t("已删除") });
    },
    [currentKind, mutate],
  );

  /**
   * 列表上的行 → 要删的邮件: 多封的会话行代表整个会话, 换成会话在这个文件夹里的全部邮件 (同 Outlook);
   * 单封邮件与平铺的列表 (草稿、定时发送) 只有它自己。
   * 文件夹视图按本地缓存找全 (较早的往来可能还在没加载的下一页); 未读、筛选文件夹、搜索这类
   * 没有单一文件夹的视图只取列表里已有的同一会话的邮件。
   */
  const conversationKeys = useCallback(
    async (rowKeys: string[]): Promise<string[]> => {
      if (flatList) return rowKeys;
      const list = emailsRef.current;
      const out = new Set(rowKeys);
      await Promise.all(
        rowKeys.map(async (key) => {
          const row = list.find((e) => emailKey(e) === key);
          if (!row?.threadId || (row.threadCount ?? 0) < 2) return;
          const tk = threadKey(row);
          for (const e of list) if (threadKey(e) === tk) out.add(emailKey(e));
          const box = searching ? "" : listBoxOf(row.accountId);
          if (!box) return;
          const members = (await api.threadEmails(row.accountId, row.id).catch(() => null)) ?? [];
          for (const m of members) if (m.mailboxIds?.includes(box)) out.add(emailKey(m));
        }),
      );
      return [...out];
    },
    [flatList, searching, listBoxOf],
  );

  /** 正在找会话成员的行: 连按两次 Delete 时第二次不再对同一行操作一遍。 */
  const resolving = useRef(new Set<string>());

  /**
   * 对列表上的行执行删除、归档、移动、垃圾邮件: 会话行作用于整个会话在本文件夹里的邮件 (同 Outlook);
   * single: 操作的是展开会话里的一封 (点选或键盘走到的), 只作用于它自己。
   * 都可以撤销 (操作提示与 Ctrl/⌘+Z), 所以不先询问。
   */
  const onRows = useCallback(
    (rowKeys: string[], single: boolean, run: (keys: string[]) => void) => {
      if (rowKeys.length === 0) return;
      if (single) return run(rowKeys);
      if (rowKeys.some((key) => resolving.current.has(key))) return;
      for (const key of rowKeys) resolving.current.add(key);
      void conversationKeys(rowKeys)
        .then(run)
        .finally(() => {
          for (const key of rowKeys) resolving.current.delete(key);
        });
    },
    [conversationKeys],
  );

  /**
   * 删除列表上的行 (会话行 = 整个会话, 见 onRows)。
   * permanent: Shift+Delete, 不放入回收站直接彻底删除, 总要确认 (同 Outlook); 回收站里的删除本来就是彻底删除。
   */
  const deleteRows = useCallback(
    (rowKeys: string[], opts: { single?: boolean; permanent?: boolean } = {}) =>
      onRows(rowKeys, !!opts.single, (keys) => {
        if (!opts.permanent && currentKind !== "trash") {
          mutate({ keys, remove: true, op: (acc, ids) => api.trashEmails(acc, ids), done: t("已删除") });
          return;
        }
        const what =
          keys.length > rowKeys.length
            ? t("这个会话里的 {0} 封邮件", keys.length)
            : keys.length > 1
              ? t("选中的 {0} 封邮件", keys.length)
              : t("这封邮件");
        if (!window.confirm(t("彻底删除{0}？此操作无法撤销。", what))) return;
        mutate({ keys, remove: true, undoable: false, op: (acc, ids) => api.deleteEmails(acc, ids), done: t("已彻底删除") });
      }),
    [onRows, currentKind, mutate],
  );

  /**
   * 选中的是展开会话里的一封 (而不是会话行) 时记下它的键: 这时操作只作用于这一封。
   * 点选 (selectEmail) 与键盘走到 (ListNav 的 member) 都会设置; 选中换到别处即失效。
   * 会话行那封在展开区里也有一行, 键相同, 所以不能从 selectedKey 推断。
   */
  const pickedMember = useRef("");
  useEffect(() => {
    if (pickedMember.current !== selectedKey) pickedMember.current = "";
  }, [selectedKey]);

  const archiveIds = useCallback(
    (keys: string[]) =>
      mutate({ keys, remove: true, op: (acc, ids) => api.archiveEmails(acc, ids), done: t("已归档") }),
    [mutate],
  );

  /** 移动到某账号的文件夹。文件夹属于各自的账号, 只移动 keys 里属于该账号的邮件。 */
  const moveIds = useCallback(
    (keys: string[], acc: string, target: string) => {
      const box = mailboxesByAccount[acc]?.find((m) => m.id === target);
      mutate({
        keys: keys.filter((key) => parseEmailKey(key).accountId === acc),
        remove: true,
        op: (a, ids) => api.moveEmails(a, ids, target),
        done: box ? t("已移动到「{0}」", mailboxLabel(box)) : t("已移动"),
      });
    },
    [mailboxesByAccount, mutate],
  );

  const junkIds = useCallback(
    (keys: string[], junk: boolean) =>
      mutate({
        keys,
        remove: true,
        op: (acc, ids) => api.markJunk(acc, ids, junk),
        done: junk ? t("已标记为垃圾邮件") : t("已移回收件箱"),
      }),
    [mutate],
  );

  // 拖到侧栏文件夹: 进出垃圾邮件与「标记为垃圾邮件 / 不是垃圾邮件」一样打 $junk / $notjunk, 供服务端学习。
  // 拖的是会话行时移动整个会话 (同「移动到」); single: 展开区里的一封, 只移它。
  const dropIds = useCallback(
    (keys: string[], acc: string, target: string, single: boolean) => {
      const kind = mailboxesByAccount[acc]?.find((m) => m.id === target)?.kind;
      onRows(keys, single, (all) => {
        const own = all.filter((key) => parseEmailKey(key).accountId === acc);
        if (kind === "junk") junkIds(own, true);
        else if (kind === "inbox" && currentKind === "junk") junkIds(own, false);
        else moveIds(all, acc, target);
      });
    },
    [mailboxesByAccount, currentKind, onRows, junkIds, moveIds],
  );

  /** undoable 为 false 用于打开邮件时自动标为已读: 那不是用户的操作, 不该占掉 Ctrl+Z。 */
  const markReadIds = useCallback(
    (keys: string[], read: boolean, undoable = true) =>
      mutate({
        keys,
        patch: { isUnread: !read },
        // 在「未读」里由用户标为已读的移出列表, 选中跳到下一封, 同删除。自动标记 (打开、回复) 的不移:
        // 否则跳到的下一封又被自动标为已读, 一路标下去。
        leave: read && undoable && unreadOnly,
        undoable,
        op: (acc, ids) => api.markRead(acc, ids, read),
      }),
    [mutate, unreadOnly],
  );

  /**
   * 用户在列表行上标记已读 / 未读。会话行标为已读时整个会话在本文件夹里的邮件都标为已读,
   * 否则行上的未读点 (会话里任一封未读) 不会消失; 标为未读只标会话行那一封, 足以让会话重新显示为未读,
   * 不把整串往来都变回未读。single: 展开区里的一封, 只标它。
   */
  const markRowsRead = useCallback(
    (rowKeys: string[], read: boolean, single = false) => {
      if (!read || single) markReadIds(rowKeys, read);
      else onRows(rowKeys, false, (keys) => markReadIds(keys, true));
    },
    [markReadIds, onRows],
  );

  /**
   * 回复、回复全部、转发一封未读邮件时把它标为已读 (与 Outlook 一样)。设置为「从不 (手动标记)」时也标:
   * 那个设置管的是打开邮件时的自动标记, 回复是用户对这封邮件的明确操作。
   * 不占 Ctrl+Z: 已读只是回复的附带结果。
   */
  const markReadOnReply = useCallback(
    (email: EmailSummary | EmailDetail) => {
      const key = emailKey(email);
      const shown = currentEmail.current;
      const unread =
        emailsRef.current.find((e) => emailKey(e) === key)?.isUnread ??
        (shown && emailKey(shown) === key ? shown.isUnread : email.isUnread);
      if (unread) markReadIds([key], true, false);
    },
    [markReadIds],
  );

  const flagIds = useCallback(
    (keys: string[], flagged: boolean) =>
      mutate({ keys, patch: { isFlagged: flagged }, op: (acc, ids) => api.markFlagged(acc, ids, flagged) }),
    [mutate],
  );

  /** 待办旗标 (设置里打开「用旗标标记待办」时): 一并改 $flagged 与 $completed, 可撤销。 */
  const taskFlagIds = useCallback(
    (keys: string[], state: TaskFlagState) =>
      mutate({ keys, patch: taskFlagPatch(state), op: (acc, ids) => api.setTaskFlag(acc, ids, state) }),
    [mutate],
  );

  /** 点旗标或星标, 快捷键同。旗标模式下: 没有 → 待办 → 完成 → 待办 (同 Outlook)。 */
  const toggleFlag = useCallback(
    (email: EmailSummary | EmailDetail) =>
      marks.taskFlags
        ? taskFlagIds([emailKey(email)], nextTaskFlag(taskFlagState(email)))
        : flagIds([emailKey(email)], !email.isFlagged),
    [flagIds, taskFlagIds, marks.taskFlags],
  );

  const togglePin = useCallback(
    (email: EmailSummary) =>
      mutate({
        keys: [emailKey(email)],
        patch: { isPinned: !email.isPinned },
        op: (acc, ids) => api.setPinned(acc, ids, !email.isPinned),
      }),
    [mutate],
  );

  const setLabelIds = useCallback(
    (keys: string[], label: string, set: boolean) => {
      Promise.all([...groupByAccount(keys)].map(([acc, ids]) => api.setLabel(acc, ids, label, set)))
        .then(refreshCurrent)
        .catch((err) => toast.error(errorMessage(err)));
    },
    [refreshCurrent],
  );

  /** 列表里点选邮件。草稿直接进入编辑; 展开的会话里的成员不在 emails 里, 由列表把摘要一并传来。 */
  const selectEmail = useCallback(
    async (key: string, member?: EmailSummary) => {
      pickedMember.current = member ? key : "";
      const current = beginDraftIntent(intent);
      const summary = emails.find((e) => emailKey(e) === key) ?? member;
      if (currentKind !== "drafts" && !summary?.isDraft) {
        if (!(await setDraft(null))) return;
        setSelectedKey(key);
        setMobileView("detail");
        return;
      }
      const { accountId: acc, id } = parseEmailKey(key);
      if (windows && (await focusDraftWindow(draftWindows.current, acc, id))) return;
      if (!current()) return;
      try {
        let email = await api.getEmail(acc, id);
        if (!email.bodyFetched && current()) email = await api.fetchBody(acc, id);
        const d = draftFromEmail(email, acc);
        if (!current() || !email.bodyFetched || !(await setDraft(d))) return;
        // 手机上写信页盖在列表上, 选中它会让下面的阅读页打开这封草稿。
        if (!compactRef.current) setSelectedKey(key);
        findOriginal(email)
          .then((ref) => ref && setFoundSource({ draft: d, ref }))
          .catch(() => {});
      } catch (err) {
        toast.error(errorMessage(err));
      }
    },
    [emails, currentKind, setDraft, windows],
  );

  /**
   * 选中 (阅读栏里开着) 的那封所在的会话行: 多选的单位是列表上的会话行, 展开区里的往来不参加。
   * 不在列表上时为空串。
   */
  const openRowOf = useCallback(
    (rowKeys: string[]): string => {
      if (!selectedKey || rowKeys.includes(selectedKey)) return selectedKey;
      const shown = currentEmail.current;
      const sel = emails.find((e) => emailKey(e) === selectedKey) ?? (shown && emailKey(shown) === selectedKey ? shown : null);
      if (!sel) return "";
      const tk = threadKey(sel);
      return rowKeys.find((k) => emails.some((e) => emailKey(e) === k && threadKey(e) === tk)) ?? "";
    },
    [emails, selectedKey],
  );

  /** 焦点行: Shift/Ctrl+方向键从这里走; 没走过 (或没有多选时选中换了) 就是选中的那封所在的行。 */
  const cursorRowOf = useCallback(
    (rowKeys: string[]): string => {
      const c = selCursor.current;
      if (c.key && rowKeys.includes(c.key) && (checked.size > 0 || c.at === selectedKey)) return c.key;
      return openRowOf(rowKeys);
    },
    [checked, selectedKey, openRowOf],
  );

  /**
   * 改变多选, 同 Windows 资源管理器:
   * range: 起点到 key 的区间换掉原来的多选 (Shift); addRange: 区间加在定下起点时的多选上 (Ctrl+Shift);
   * unionRange: 区间加在现在的多选上 (Shift+点头像); toggle: 加选或取消 key, 它成为新的起点 (点头像);
   * toggleWithOpen: 同 toggle, 但还没有多选时阅读栏里开着的那封也算已选 (Ctrl+点击行、Ctrl+空格, 同 Outlook)。
   */
  const pickRows = useCallback(
    (key: string, mode: "range" | "addRange" | "unionRange" | "toggle" | "toggleWithOpen") => {
      const rowKeys = listNav.current?.rowKeys() ?? [];
      const open = openRowOf(rowKeys);
      let next: Set<string>;
      if (mode === "range" || mode === "addRange" || mode === "unionRange") {
        if (checked.size === 0 || !rowKeys.includes(selAnchor.current)) {
          selAnchor.current = rowKeys.includes(open) ? open : key;
          selBase.current = new Set(checked);
        }
        const a = rowKeys.indexOf(selAnchor.current);
        const b = rowKeys.indexOf(key);
        const range = a >= 0 && b >= 0 ? rowKeys.slice(Math.min(a, b), Math.max(a, b) + 1) : [key];
        const base = mode === "range" ? [] : mode === "addRange" ? [...selBase.current] : [...checked];
        next = new Set([...base, ...range]);
      } else {
        next = new Set(checked.size === 0 && mode === "toggleWithOpen" && open ? [open] : checked);
        if (next.has(key)) next.delete(key);
        else next.add(key);
        selAnchor.current = key;
        selBase.current = next;
      }
      selCursor.current = { key, at: selectedKey };
      setChecked(next);
    },
    [checked, selectedKey, openRowOf],
  );

  /** 列表上点行或头像勾选 (见 EmailList 的 onCheck)。 */
  const checkEmail = useCallback(
    (key: string, { shift, ctrl, row }: { shift: boolean; ctrl: boolean; row: boolean }) => {
      if (shift) pickRows(key, !row ? "unionRange" : ctrl ? "addRange" : "range");
      else pickRows(key, row ? "toggleWithOpen" : "toggle");
    },
    [pickRows],
  );

  /** 不带修饰键点开一行: 多选收起, 只选中这一封 (同 Outlook)。手机上多选时点行是勾选 (MobileEmailList), 到不了这里。 */
  const openFromList = useCallback(
    (key: string, member?: EmailSummary) => {
      if (checked.size > 0) setChecked(new Set());
      void selectEmail(key, member);
    },
    [checked, selectEmail],
  );

  async function sync() {
    if (syncing || (!unified && !accountId)) return;
    setSyncing(true);
    try {
      // 统一视图里同步全部账号。
      await Promise.all((unified ? accounts.map((a) => a.id) : [accountId]).map((acc) => api.syncNow(acc)));
      reload();
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setSyncing(false);
    }
  }

  // 手机上又点了一次底部的「邮件」: 先回到顶部, 已在顶部就回到日常入口 (全部账号的收件箱, 只有一个账号时是它的收件箱)。
  useEffect(
    () =>
      listen("mailHome", () => {
        const el = listScrollRef.current;
        if (el && el.scrollTop > 0) {
          el.scrollTo({ top: 0, behavior: "smooth" });
          return;
        }
        setQuery("");
        setFilters(EMPTY_FILTERS);
        setSearchOpen(false);
        if (accounts.length > 1) setUnified("inbox");
        else {
          const inbox = mailboxes.find((m) => m.kind === "inbox");
          setUnified("");
          if (inbox) setMailboxId(inbox.id);
        }
      }),
    [accounts.length, mailboxes],
  );

  // 当前列表为空是不是因为首次同步还没做完: 还没有任何文件夹可选, 或在看的账号还没同步过。
  const pendingAccounts = syncStatus?.pending ?? [];
  const viewPending = unified
    ? pendingAccounts.length > 0
    : mailboxId
      ? pendingAccounts.includes(accountId)
      : pendingAccounts.length > 0;
  const firstSyncRunning = viewPending && (!!syncStatus?.running || retryingSync);
  // 在看的账号是 czlmail 网关账号且上游邮箱不可用: 空列表说明原因, 不显示「没有邮件」。
  const viewedAccount = !unified ? accounts.find((a) => a.id === accountId) : undefined;
  const viewedUpstream = viewedAccount && !upstreamOK(viewedAccount.upstream) ? viewedAccount.upstream : undefined;

  async function retryFirstSync() {
    if (retryingSync) return;
    setRetryingSync(true);
    try {
      // 逐个来: 第一个就失败时 (多半是网络) 不必把剩下的也各等一遍超时。
      for (const acc of pendingAccounts) await api.syncNow(acc);
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setRetryingSync(false);
      api
        .getMailSyncStatus()
        .then(setSyncStatus)
        .catch(() => {});
    }
  }

  /** 文件夹 acc/box 的变化是否会出现在当前列表里。 */
  const showsMailbox = useCallback(
    (acc: string, box: string) => (unified ? isMixedView(unified) || listBoxOf(acc) === box : acc === accountId && box === mailboxId),
    [unified, listBoxOf, accountId, mailboxId],
  );

  const importInto = useCallback(
    async (acc: string, box: string) => {
      try {
        const res = await api.importEmails(acc, box);
        if (!res || (res.imported === 0 && res.failed === 0)) return;
        if (res.failed > 0) {
          toast.warning(t("导入 {0} 封，失败 {1} 封：{2}", res.imported, res.failed, res.firstError));
        } else {
          toast.success(t("已导入 {0} 封", res.imported));
        }
        loadMailboxes(acc);
        if (showsMailbox(acc, box)) reload();
      } catch (err) {
        toast.error(errorMessage(err));
      }
    },
    [showsMailbox, loadMailboxes, reload],
  );

  /**
   * 跑一次导出成 .zip, 提示里带进度与「取消」(几万封的文件夹要下载很久)。同一时刻只跑一个:
   * 进度事件与取消都不区分是哪一次导出。
   * 结果: 取消了保存对话框 (path 为空且没有失败) 时收起提示, 中途取消时说一声, 部分失败时说出第一条原因。
   */
  const exporting = useRef(false);
  const runExport = useCallback(async (title: string, job: () => Promise<main.ExportResult | null>) => {
    if (exporting.current) {
      toast.info(t("已有一个导出在进行，等它完成或先取消。"));
      return;
    }
    exporting.current = true;
    const id = "export-zip";
    const action = { label: t("取消"), onClick: () => void api.cancelExport().catch(() => {}) };
    toast.loading(title, { id, action, duration: Infinity });
    const off = onEvent(Events.exportProgress, (done: number, total: number) =>
      toast.loading(`${title} ${done} / ${total}`, { id, action, duration: Infinity }),
    );
    // 结果的提示不带「取消」, 也照常自动消失。
    const settled = { id, action: undefined, duration: undefined };
    try {
      const res = await job();
      if (res?.cancelled) toast.info(t("已取消导出"), settled);
      else if (!res || (!res.path && res.failed === 0)) toast.dismiss(id);
      else if (res.failed > 0)
        toast.warning(t("导出 {0} 封，失败 {1} 封：{2}", res.exported, res.failed, errorMessage(res.firstError)), settled);
      else toast.success(t("已导出 {0} 封到 {1}", res.exported, res.path), settled);
    } catch (err) {
      toast.error(errorMessage(err), settled);
    } finally {
      off();
      exporting.current = false;
    }
  }, []);

  /**
   * 右键「导出为 .eml / .zip」: 一封存成 .eml (同阅读栏「导出为 .eml」); 多封 (会话行代表的整个会话也是) 存成一个 .zip,
   * 每封一个 .eml, 「导入 .eml 或 .zip」可以原样导回。同一会话的 .zip 用会话主题起名。
   */
  const exportKeys = useCallback(
    async (keys: string[]) => {
      if (keys.length === 0) return;
      if (keys.length === 1) {
        const { accountId: acc, id } = parseEmailKey(keys[0]);
        try {
          const path = await api.exportEmail(acc, id);
          if (path) toast.success(t("已导出到 {0}", path));
        } catch (err) {
          toast.error(errorMessage(err));
        }
        return;
      }
      const rows = keys.map((key) => emailsRef.current.find((e) => emailKey(e) === key));
      const first = rows[0];
      const oneThread = !!first?.threadId && rows.every((e) => e && threadKey(e) === threadKey(first));
      const name = oneThread && first.subject ? first.subject : t("导出的邮件");
      await runExport(t("正在导出 {0} 封邮件…", keys.length), () => api.exportEmails(keys, name));
    },
    [runExport],
  );

  /** 「全部账号」里一类文件夹的右键「导出」: 各账号的同类文件夹进同一个 .zip, 每个账号一个子文件夹。 */
  const exportUnified = useCallback(
    async (boxes: { accountId: string; mailbox: Mailbox; accountLabel: string }[], label: string) => {
      const withMail = boxes.filter((b) => b.mailbox.totalEmails > 0);
      if (withMail.length === 0) return;
      await runExport(t("正在导出「{0}」…", label), () =>
        api.exportMailboxes(
          withMail.map((b) => `${b.accountId}/${b.mailbox.id}`),
          withMail.map((b) => b.accountLabel),
          label,
        ),
      );
    },
    [runExport],
  );

  const importEmails = useCallback(() => {
    // 统一视图不是一个文件夹, 不知道导入到哪个账号。
    if (unified || !accountId || !mailboxId) {
      toast.error(t("请先选择一个文件夹"));
      return;
    }
    importInto(accountId, mailboxId);
  }, [unified, accountId, mailboxId, importInto]);

  /** 侧栏文件夹右键菜单里涉及邮件的操作。标记已读与清空同样先显示结果, 后台逐批处理。 */
  const folderAction = useCallback(
    async (acc: string, action: "markRead" | "import" | "export" | "empty" | "refresh", box: Mailbox) => {
      const name = mailboxLabel(box);
      const isCurrent = showsMailbox(acc, box.id);
      // 列表里属于这个文件夹的邮件; 未读视图分不出, 等重新加载。
      const inBox = (e: EmailSummary) => e.accountId === acc && !isMixedView(unified);
      const toastId = `folder:${action}:${acc}/${box.id}`;
      switch (action) {
        case "import":
          return importInto(acc, box.id);
        case "export":
          // 整个文件夹在服务端的全部邮件, 不只是已经加载到本地的那一段。
          return runExport(t("正在导出「{0}」…", name), () => api.exportMailbox(acc, box.id, name));
        case "refresh":
          try {
            await api.syncNow(acc);
            loadMailboxes(acc);
            if (isCurrent) reload();
          } catch (err) {
            toast.error(errorMessage(err));
          }
          return;
        case "markRead":
          adjustUnread(acc, box.id, "zero");
          if (isCurrent) {
            setEmails((prev) =>
              prev.map((e) => (e.isUnread && inBox(e) ? ({ ...e, isUnread: false } as EmailSummary) : e)),
            );
          }
          toast.loading(t("正在将「{0}」标记为已读…", name), { id: toastId });
          try {
            const n = await api.markMailboxRead(acc, box.id);
            toast.success(n > 0 ? t("已将 {0} 封标记为已读", n) : t("没有未读邮件"), { id: toastId });
          } catch (err) {
            toast.error(errorMessage(err), { id: toastId });
          }
          loadMailboxes(acc);
          if (isCurrent) reload();
          return;
        case "empty": {
          if (!window.confirm(t("彻底删除「{0}」里的全部 {1} 封邮件？此操作无法撤销。", name, box.totalEmails))) return;
          const key = `${acc}/${box.id}`;
          emptying.current.add(key);
          adjustUnread(acc, box.id, "zero");
          if (isCurrent) {
            if (unified) {
              setEmails((prev) => prev.filter((e) => !inBox(e)));
            } else {
              setEmails([]);
              setSelectedKey("");
              setChecked(new Set());
              setHasMore(false);
            }
          }
          toast.loading(t("正在清空「{0}」…", name), { id: toastId });
          try {
            const n = await api.emptyMailbox(acc, box.id);
            toast.success(t("已清空「{0}」，删除 {1} 封", name, n), { id: toastId });
          } catch (err) {
            toast.error(errorMessage(err), { id: toastId });
          } finally {
            emptying.current.delete(key);
          }
          loadMailboxes(acc);
          if (isCurrent) reload();
          return;
        }
      }
    },
    [unified, showsMailbox, importInto, runExport, loadMailboxes, reload, adjustUnread],
  );

  /**
   * 回复、回复全部。已经有一封回复这封邮件的草稿时接着写那封 (同 Outlook), 不另起一封;
   * 找不到或读不到就照旧新建。转发不走这里, 总是新建。
   */
  const startReply = useCallback(
    async (email: EmailDetail, all: boolean) => {
      const acc = email.accountId;
      // 这封的回复已经开在写信面板里 (面板里可能有还没存下的改动): 留在那里, 不重开。
      const current = beginDraftIntent(intent);
      const open = openDraft.current?.replyTo;
      if (open?.accountId === acc && open.emailId === email.id) return;
      // 先让写信面板把改动存好再找草稿: 面板里正开着的可能就是这封的回复, 没存之前本地缓存里是旧版本,
      // 按旧版本续写会留下两封草稿, 面板里也是旧内容。
      if (leaveDraft.current && !(await leaveDraft.current())) return;
      if (!current()) return;
      const existing = await findReplyDraft(email, mailboxesByAccount[acc] ?? []).catch(() => null);
      if (!current()) return;
      // 这封回复正开在单独的写信窗口里: 把那个窗口置前。
      if (existing && windows && (await focusDraftWindow(draftWindows.current, acc, existing.id))) {
        markReadOnReply(email);
        return;
      }
      if (existing) {
        if (!(await setDraft({
          ...draftFromEmail(existing, acc),
          references: [email.inReplyTo, email.messageId].filter(Boolean) as string[],
          replyTo: { accountId: acc, emailId: email.id },
        }))) return;
        toast(t("继续编辑未发送的回复"));
      } else {
        if (!(await setDraft(replyDraft(acc, email, all)))) return;
      }
      markReadOnReply(email);
    },
    [mailboxesByAccount, setDraft, markReadOnReply, windows],
  );

  /** 列表右键的回复、转发要用完整邮件(正文、附件): 先读缓存, 没有正文时再拉。 */
  const withDetail = useCallback(async (e: EmailSummary, fn: (email: EmailDetail) => void) => {
    const current = beginDraftIntent(intent);
    try {
      let email = await api.getEmail(e.accountId, e.id);
      if (!email.bodyFetched) email = await api.fetchBody(e.accountId, e.id);
      if (current()) fn(email);
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }, []);

  /**
   * 多选后作为附件转发: 每封的原文 (blob 就是完整的 RFC 5322 原文) 作为一个 .eml 附件放进同一封新邮件。
   * 写信用选中最多的那个账号 (一样多时用平时写信的账号); 其它账号的原文要先搬过去 (blob 只在所在账号可用), 搬不过去就不开写信面板。
   */
  const forwardAsAttachments = useCallback(
    async (keys: string[]) => {
      if (keys.length === 0) return;
      const current = beginDraftIntent(intent);
      try {
        const emails = await Promise.all(keys.map((key) => {
          const { accountId: acc, id } = parseEmailKey(key);
          return api.getEmail(acc, id);
        }));
        if (!current()) return;
        emails.sort((a, b) => new Date(a.receivedAt).getTime() - new Date(b.receivedAt).getTime());
        const count = new Map<string, number>();
        for (const e of emails) count.set(e.accountId, (count.get(e.accountId) ?? 0) + 1);
        // 一样多时优先平时写信的账号 (统一视图里是个人账号), 免得发件人变成某个共享邮箱。
        const target = [...count].sort((a, b) => b[1] - a[1] || Number(b[0] === composeAccount) - Number(a[0] === composeAccount))[0][0];
        const attachments: UploadedAttachment[] = [];
        for (const e of emails) {
          const name = `${e.subject || "email"}.eml`;
          let blobId = e.blobId;
          if (e.accountId !== target) {
            const ref = main.AttachmentRef.createFrom({ blobId, type: "message/rfc822", name, cid: "" });
            const [moved] = (await api.transferAttachments(e.accountId, target, [ref])) ?? [];
            if (!current()) return;
            if (!moved) throw new Error(t("没能把邮件原文搬到写信的账号"));
            blobId = moved.blobId;
          }
          attachments.push({ blobId, type: "message/rfc822", name, size: e.size });
        }
        const first = emails[0];
        await setDraft({
          accountId: target,
          to: "",
          cc: "",
          // 主题不随界面语言: 收件人看到的是 Fwd: 加第一封的主题, 多封时标出还有几封。
          subject: withPrefix("Fwd:", first.subject) + (emails.length > 1 ? ` (+${emails.length - 1})` : ""),
          html: "",
          attachments,
          // 发件身份只能取写信账号自己的: 按这些邮件寄到的地址匹配。
          fromCandidates: emails.filter((e) => e.accountId === target).flatMap(fromCandidatesOf),
          ...(emails.length === 1 ? { forwardOf: { accountId: first.accountId, emailId: first.id } } : {}),
        });
      } catch (err) {
        toast.error(errorMessage(err));
      }
    },
    [setDraft, composeAccount],
  );

  /** 显示一封本地 .eml: 先让写信面板存好, 再清掉列表选中。 */
  const selectedRef = useRef(selectedKey);
  useEffect(() => {
    selectedRef.current = selectedKey;
  }, [selectedKey]);

  /**
   * 显示一封本地 .eml。写信面板开着时不动它 (双击外部 .eml 不该把写到一半的信关掉), 关掉写信面板后显示。
   * 从文件邮件里再打开里面的 .eml 时, 回去的目标仍是最初那封。
   */
  const openFileEmail = useCallback((req: { detail: EmailDetail; name: string }) => {
    const back = selectedRef.current;
    setFileEmail((prev) => ({ ...req, back: prev ? prev.back : back }));
    setSelectedKey("");
    if (openDraft.current) {
      toast(t("已打开 {0}，关闭写信面板后显示", req.name));
      return;
    }
    setMobileView("detail");
  }, []);

  const closeFileEmail = useCallback(() => {
    const back = fileEmail?.back ?? "";
    setFileEmail(null);
    if (back) setSelectedKey(back);
  }, [fileEmail]);

  useEffect(() => {
    const pending = takePendingFileEmail();
    if (pending) queueMicrotask(() => openFileEmail(pending));
    return listen("openFileEmail", (req) => {
      takePendingFileEmail();
      openFileEmail(req);
    });
  }, [openFileEmail]);

  /**
   * 在新窗口中打开 (同 Outlook 双击): 草稿在新窗口里接着写, 其它邮件单独一个阅读窗口。
   * 这封草稿正开在写信面板里时由面板存好再挪过去 (存草稿是建新删旧, 列表里的 id 可能已经过时), 免得两处同时编辑。
   */
  const openInWindow = useCallback(
    async (email: EmailSummary | EmailDetail) => {
      const acc = email.accountId;
      try {
        if (!email.isDraft && currentKind !== "drafts") {
          await openMessageWindow(acc, email.id, email.subject);
          return;
        }
        // 已经开在写信窗口里 (哪怕存过之后 id 变了): 置前那个窗口。
        if (await focusDraftWindow(draftWindows.current, acc, email.id)) {
          beginDraftIntent(intent);
          return;
        }
        if (openDraft.current?.draftId === email.id && popOutDraft.current) {
          popOutDraft.current();
          return;
        }
        // 双击的第一下已经开始在面板里打开这封草稿: 取消它, 只在新窗口里打开。
        beginDraftIntent(intent);
        await openDraftWindow(acc, email.id, email.subject);
      } catch (err) {
        toast.error(errorMessage(err));
      }
    },
    [currentKind],
  );

  /** 写信面板的「在新窗口中打开」: 草稿已经存好, 新窗口接着写, 面板关掉。 */
  const popOutCompose = useCallback(
    async (target: { accountId: string; draftId: string; subject: string }) => {
      const d = openDraft.current;
      if (d && target.draftId) {
        // 存下来的草稿里只有 In-Reply-To: 回复、转发的是哪封与 References 交给新窗口。
        const source = foundSource?.draft === d ? foundSource.ref : undefined;
        putDraftHandoff(target.accountId, target.draftId, {
          replyTo: d.replyTo ?? source,
          forwardOf: d.forwardOf,
          references: d.references,
        });
      }
      try {
        await openDraftWindow(target.accountId, target.draftId, target.subject);
      } catch (err) {
        toast.error(errorMessage(err));
        return;
      }
      if (openDraft.current !== d) return;
      ++intent.current;
      if (d?.draftId && d.accountId) {
        const key = emailKey({ accountId: d.accountId, id: d.draftId });
        setSelectedKey((cur) => (cur === key ? "" : cur));
      }
      commitDraft(null);
      // 草稿箱里换成刚存的这封。
      reload();
    },
    [foundSource, commitDraft, reload],
  );

  const menuActions = useMemo<EmailMenuActions>(
    () => ({
      reply: (email, all) => withDetail(email, (d) => startReply(d, all)),
      forward: (email, asAttachment) =>
        withDetail(email, (d) => {
          setDraft(asAttachment ? forwardAsAttachmentDraft(d, email.accountId) : forwardDraft(d, email.accountId));
          markReadOnReply(email);
        }),
      forwardAsAttachments,
      exportEmails: exportKeys,
      archive: archiveIds,
      trash: trashIds,
      move: moveIds,
      junk: junkIds,
      markRead: markReadIds,
      toggleFlag,
      taskFlag: taskFlagIds,
      togglePin,
      setLabel: setLabelIds,
      openInWindow: windows ? (email) => void openInWindow(email) : undefined,
    }),
    [withDetail, startReply, setDraft, markReadOnReply, forwardAsAttachments, exportKeys, archiveIds, trashIds, moveIds, junkIds, markReadIds, toggleFlag, taskFlagIds, togglePin, setLabelIds, windows, openInWindow],
  );
  // 会话行的右键菜单: 删除、归档、移动、垃圾邮件、标为已读作用于整个会话 (展开区里的成员行用 menuActions, 只作用于那一封)。
  const threadMenuActions = useMemo<EmailMenuActions>(
    () => ({
      ...menuActions,
      archive: (keys) => onRows(keys, false, archiveIds),
      trash: (keys) => deleteRows(keys),
      exportEmails: (keys) => onRows(keys, false, exportKeys),
      move: (keys, acc, target) => onRows(keys, false, (all) => moveIds(all, acc, target)),
      junk: (keys, junk) => onRows(keys, false, (all) => junkIds(all, junk)),
      markRead: (keys, read) => markRowsRead(keys, read),
    }),
    [menuActions, onRows, deleteRows, archiveIds, moveIds, junkIds, markRowsRead, exportKeys],
  );

  /**
   * 单封标为未读之后关闭阅读栏, 否则停留在这封上会被再次自动标记已读。
   * 设置为「从不（手动标记）」时没有自动标记, 邮件留在原处, 可以接着用键盘操作。
   */
  const leaveAfterUnread = useCallback((key: string) => {
    api
      .getSettings()
      .then((s) => s?.markRead ?? "immediate")
      .catch(() => "immediate")
      .then((mode) => {
        if (mode !== "never") setSelectedKey((cur) => (cur === key ? "" : cur));
      });
  }, []);

  // 阅读栏打开的邮件; 统一视图里它的账号不一定是 accountId。
  const actionsFor = useCallback(
    (email: EmailDetail): ToolbarActions => {
      const acc = email.accountId;
      const key = emailKey(email);
      const remember = () => {
        openThread.current = { key, accountId: acc, threadId: email.threadId };
      };
      // 选中的是会话行时作用于整个会话, 是展开区里的那一封 (点选或键盘走到) 时只作用于它。
      // 在操作时才读: 工具条可能一直拿着这份 actions, 而点会话行与点展开区里同一封的键相同, 不会重新生成。
      const single = () => pickedMember.current === key;
      const startFrom = (d: ComposeDraft) => {
        setDraft(d);
        markReadOnReply(email);
      };
      return {
        reply: () => startReply(email, false),
        replyAll: () => startReply(email, true),
        forward: () => startFrom(forwardDraft(email, acc)),
        forwardAsAttachment: () => startFrom(forwardAsAttachmentDraft(email, acc)),
        archive: () => {
          remember();
          onRows([key], single(), archiveIds);
        },
        trash: () => {
          remember();
          deleteRows([key], { single: single() });
        },
        move: (target) => {
          remember();
          onRows([key], single(), (keys) => moveIds(keys, acc, target));
        },
        setLabel: (label, set) => setLabelIds([key], label, set),
        junk: (junk) => {
          remember();
          onRows([key], single(), (keys) => junkIds(keys, junk));
        },
        markUnread: () => {
          markReadIds([key], false);
          leaveAfterUnread(key);
        },
        toggleFlag: () => toggleFlag(email),
        taskFlag: (state) => taskFlagIds([key], state),
        print: () => printEmail(email, false),
        viewSource: () => setSourceTarget({ accountId: acc, emailId: email.id }),
        exportEml: async () => {
          try {
            const path = await api.exportEmail(acc, email.id);
            if (path) toast.success(t("已导出到 {0}", path));
          } catch (err) {
            toast.error(errorMessage(err));
          }
        },
        importEml: importEmails,
        showShortcuts: () => setShowShortcuts(true),
        toggleFocus: () => setFocusMode((f) => !f),
        toggleBodyLight: () => setBodyAppearance(bodyAppearance === "light" ? "follow" : "light"),
        openInWindow: windows ? () => void openInWindow(email) : undefined,
      };
    },
    [archiveIds, onRows, deleteRows, moveIds, setLabelIds, junkIds, markReadIds, markReadOnReply, leaveAfterUnread, toggleFlag, taskFlagIds, importEmails, bodyAppearance, setBodyAppearance, setDraft, startReply, windows, openInWindow],
  );

  /**
   * 回复、转发本地 .eml: 引用的附件与内嵌图片只在本机内存里 (blob id 以 eml: 开头), 打开写信面板前传到写信账号。
   * 不走 startReply: 文件里的邮件不在服务器上, 没有会话可找已有的回复草稿, 也不用标已读。
   */
  const fileActions = useCallback(
    (email: EmailDetail): ToolbarActions => {
      const start = async (make: () => ComposeDraft) => {
        const current = beginDraftIntent(intent);
        try {
          const d = await uploadFileParts(make());
          if (current()) await setDraft(d);
        } catch (err) {
          toast.error(errorMessage(err));
        }
      };
      // 账号表还没读到时打开的文件没有账号, 用平时写信的账号。
      const acc = email.accountId || composeAccount;
      return {
        ...actionsFor(email),
        reply: () => start(() => replyDraft(acc, email, false)),
        replyAll: () => start(() => replyDraft(acc, email, true)),
        forward: () => start(() => forwardDraft(email, acc)),
        forwardAsAttachment: () => start(() => forwardAsAttachmentDraft(email, acc)),
        // 本机文件里的邮件不在缓存里, 新窗口读不到它。
        openInWindow: undefined,
      };
    },
    [actionsFor, setDraft, composeAccount],
  );

  /* ---------- 键盘快捷键 ---------- */

  useEffect(() => {
    // 模块切走时只是隐藏, 不卸载: 不拦这里, 在日历、设置等页面按 Delete 会删掉邮件里选中的那封。
    if (!active) return;
    function onKey(e: KeyboardEvent) {
      const target = e.target as HTMLElement | null;
      // 在输入框、对话框、菜单、工具条 (写邮件的格式按钮) 里操作时不触发。
      if (target?.closest("input, textarea, select, [contenteditable=true], [role=dialog], [role=alertdialog], [role=menu], [role=toolbar]")) return;

      // Esc 是固定的, 不在可自定义的键位里。先取消多选, 再退出全屏阅读。
      if (e.key === "Escape" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (checked.size > 0 && !focusMode) setChecked(new Set());
        else if (focusMode) setFocusMode(false);
        return;
      }

      // 列表的多选与翻页, 同 Outlook / Windows 资源管理器 (固定键位, 不能自定义):
      // Ctrl+A 全选; Shift+方向键、Home/End、PgUp/PgDn 扩展选择 (加 Ctrl 加在原来的多选上);
      // Ctrl+方向键只移动焦点行, Ctrl+空格勾选或取消它; 不带修饰键的 Home/End/PgUp/PgDn 像方向键一样打开那一封。
      const ctrl = (e.ctrlKey || e.metaKey) && !e.altKey;
      // 焦点在列表里, 或者没有焦点而最近点的是列表 (点过阅读栏的话, 这些键不归列表)。
      const inList = () => {
        const el = document.activeElement;
        if (el && el !== document.body) return !!el.closest("[data-mail-list]");
        return !lastPointer.current || !!lastPointer.current.closest("[data-mail-list]");
      };
      if (ctrl && !e.shiftKey && e.key.toLowerCase() === "a") {
        if (!inList() || emails.length === 0) return;
        e.preventDefault();
        setChecked(new Set(emails.map(emailKey)));
        return;
      }
      if (ctrl && !e.shiftKey && e.key === " ") {
        const rowKeys = listNav.current?.rowKeys() ?? [];
        const cur = cursorRowOf(rowKeys);
        if (!cur) return;
        e.preventDefault();
        pickRows(cur, "toggleWithOpen");
        listNav.current?.focusRow(cur);
        return;
      }
      const NAV: Record<string, ["line" | "page" | "edge", 1 | -1]> = {
        ArrowDown: ["line", 1],
        ArrowUp: ["line", -1],
        PageDown: ["page", 1],
        PageUp: ["page", -1],
        End: ["edge", 1],
        Home: ["edge", -1],
      };
      const nav = e.altKey ? undefined : NAV[e.key];
      const modified = e.shiftKey || ctrl;
      if (nav && (modified || nav[0] !== "line")) {
        const [kind, dir] = nav;
        if (kind !== "line" && !inList()) return;
        const rowKeys = listNav.current?.rowKeys() ?? [];
        if (rowKeys.length === 0) return;
        e.preventDefault();
        const cur = cursorRowOf(rowKeys);
        if (!modified && kind !== "line") {
          // 有多选时从焦点行跳, 多选收起成只选中跳到的那一封。
          const next = listNav.current?.jump(checked.size > 0 ? cur : selectedKey, kind, dir, true);
          if (checked.size > 0) setChecked(new Set());
          if (next) {
            pickedMember.current = "";
            setSelectedKey(emailKey(next));
          }
          return;
        }
        let to: string | undefined;
        if (kind === "line") {
          const i = rowKeys.indexOf(cur);
          to = rowKeys[i < 0 ? 0 : Math.min(rowKeys.length - 1, Math.max(0, i + dir))];
        } else {
          const next = listNav.current?.jump(cur, kind, dir, false);
          to = next ? emailKey(next) : undefined;
        }
        if (!to) return;
        if (e.shiftKey) pickRows(to, ctrl ? "addRange" : "range");
        else selCursor.current = { key: to, at: selectedKey };
        listNav.current?.focusRow(to);
        return;
      }

      // 键位见 lib/shortcuts, 用户可以在设置里改。
      const action = shortcutActionOf(e);
      if (!action) return;

      // 按屏幕上的行移动, 下一行由列表决定: 展开会话里的往来各占一行, 落到会话行时展开它 (同点击)。
      // 有多选时同 Outlook: 从焦点行走一行, 多选收起成只选中走到的那一封。
      const step = (delta: number) => {
        const cur = currentEmail.current;
        // 记下停在会话行还是展开区里的一封: 后者的删除、归档等只作用于它自己。
        const go = (next: NavTarget) => {
          const key = emailKey(next.email);
          pickedMember.current = next.member ? key : "";
          setSelectedKey(key);
        };
        let from = selectedKey;
        if (checked.size > 0) {
          from = cursorRowOf(listNav.current?.rowKeys() ?? []) || selectedKey;
          setChecked(new Set());
        }
        const next = listNav.current?.move(from, delta, cur && emailKey(cur) === from ? cur : null, go);
        if (next) go(next);
      };
      /** ← / → : 收起 / 展开选中的那封所在的会话; 收起时选中回到会话行。 */
      const openThreadOf = (open: boolean) => {
        // 收起后选中的是会话行 (哪怕原来点的是展开区里会话行那一封, 键相同)。
        if (!open) pickedMember.current = "";
        const cur = currentEmail.current;
        const head = listNav.current?.setOpen(selectedKey, open, cur && emailKey(cur) === selectedKey ? cur : null);
        if (head) setSelectedKey(emailKey(head));
      };

      /** 列表行的未读: 会话行看整个会话 (同行上的未读点), 单封与平铺列表看它自己。 */
      const rowUnread = (row: EmailSummary) => {
        if (flatList) return row.isUnread;
        const tk = threadKey(row);
        return emails.some((m) => m.isUnread && threadKey(m) === tk);
      };
      /** 已读类操作的对象: 有多选时是多选 (都是会话行), 否则是选中的那一行; single: 展开区里的一封。 */
      const readTarget = (): { keys: string[]; unread: boolean; batch: boolean; single: boolean } | null => {
        if (checked.size > 0) {
          const rows = emails.filter((m) => checked.has(emailKey(m)));
          return { keys: [...checked], unread: rows.some(rowUnread), batch: true, single: false };
        }
        const single = pickedMember.current === selectedKey;
        const row = emails.find((m) => emailKey(m) === selectedKey);
        if (row && !single) return { keys: [selectedKey], unread: rowUnread(row), batch: false, single };
        const shown = currentEmail.current;
        // 展开会话里不在本文件夹的邮件不在列表里, 用阅读栏里读到的详情。
        const one = row ?? (shown && emailKey(shown) === selectedKey ? shown : null);
        return one ? { keys: [selectedKey], unread: one.isUnread, batch: false, single } : null;
      };
      const setRead = (read: boolean | "toggle") => {
        const target = readTarget();
        if (!target) return;
        const value = read === "toggle" ? target.unread : read;
        markRowsRead(target.keys, value, target.single);
        if (!value && !target.batch) leaveAfterUnread(target.keys[0]);
      };

      const general: Partial<Record<ShortcutAction, () => void>> = {
        next: () => step(1),
        prev: () => step(-1),
        expandThread: () => openThreadOf(true),
        collapseThread: () => openThreadOf(false),
        search: () => searchRef.current?.focus(),
        help: () => setShowShortcuts(true),
        compose: () => setDraft({ to: "", cc: "", subject: "", html: "" }),
        markRead: () => setRead(true),
        markUnread: () => setRead(false),
        toggleRead: () => setRead("toggle"),
        undo: undoLast,
      };
      const run = general[action];
      if (run) {
        e.preventDefault();
        return run();
      }

      // 有多选时删除、归档等作用于整个多选 (会话行 = 整个会话), 同上方工具条的批量按钮与 Outlook;
      // 回复只能针对一封, 多选时不做。
      if (checked.size > 0) {
        const keys = [...checked];
        const bulk: Partial<Record<ShortcutAction, () => void>> = {
          archive: () => onRows(keys, false, archiveIds),
          trash: () => deleteRows(keys),
          trashForever: () => deleteRows(keys, { permanent: true }),
          // 全都已有旗标 (待办) 时取消星标 / 标为完成, 否则都加上; 旗标模式下改 $flagged 与 $completed 两个, 同批量工具条。
          toggleFlag: () => {
            const allFlagged = emails.filter((m) => checked.has(emailKey(m))).every((m) => m.isFlagged);
            if (marks.taskFlags) taskFlagIds(keys, allFlagged ? "completed" : "flagged");
            else flagIds(keys, !allFlagged);
          },
          junk: () => onRows(keys, false, (all) => junkIds(all, currentKind !== "junk")),
          forward: () => forwardAsAttachments(keys),
        };
        const fn = bulk[action];
        if (fn) {
          e.preventDefault();
          fn();
        }
        return;
      }

      const email = currentEmail.current;
      if (!email || emailKey(email) !== selectedKey) return;
      const a = actionsFor(email);
      const map: Partial<Record<ShortcutAction, () => void>> = {
        reply: a.reply,
        replyAll: a.replyAll,
        forward: a.forward,
        archive: a.archive,
        trash: a.trash,
        trashForever: () => {
          openThread.current = { key: selectedKey, accountId: email.accountId, threadId: email.threadId };
          deleteRows([selectedKey], { single: pickedMember.current === selectedKey, permanent: true });
        },
        toggleFlag: a.toggleFlag,
        junk: () => a.junk(currentKind !== "junk"),
      };
      const fn = map[action];
      if (fn) {
        e.preventDefault();
        fn();
      }
    }

    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, emails, selectedKey, checked, focusMode, currentKind, flatList, actionsFor, deleteRows, markRowsRead, leaveAfterUnread, setDraft, undoLast, cursorRowOf, pickRows, onRows, archiveIds, flagIds, taskFlagIds, marks.taskFlags, junkIds, forwardAsAttachments]);


  /**
   * 这封邮件所在的文件夹, 供右键菜单的「移动到」排除。
   * 展开会话里的邮件可能在别的文件夹(如已发送的回复), 此时不是当前列表的文件夹。
   */
  function boxOf(email: EmailSummary): string {
    const box = listBoxOf(email.accountId);
    const own = email.mailboxIds ?? [];
    return own.length === 0 || own.includes(box) ? box : own[0];
  }

  // 多选都属于同一个账号时的账号 id, 否则为空(跨账号没有共同的目标文件夹)。
  const checkedAccounts = new Set([...checked].map((key) => parseEmailKey(key).accountId));
  const checkedAccount = checkedAccounts.size === 1 ? [...checkedAccounts][0] : "";

  /** 搜索结果标出所在文件夹。 */
  function whereOf(email: EmailSummary): string {
    const boxes = mailboxesByAccount[email.accountId] ?? [];
    return (email.mailboxIds ?? [])
      .map((id) => boxes.find((m) => m.id === id))
      .filter((m): m is Mailbox => !!m)
      .map(mailboxLabel)
      .join("、");
  }

  /**
   * 统一视图与搜索结果里标出邮件属于哪个邮箱。主登录的个人邮箱是它唯一的个人邮箱时占绝大多数, 不标;
   * 共享邮箱与其它登录的邮箱才标, 列表里放用户起的名字, 没起就放 @ 前面一段, 完整地址在悬停提示里;
   * 主登录的个人邮箱起了名字也不标, 否则满屏都是同一个标签。有别的个人邮箱 (其它登录、网关) 时它就不再是
   * 绝大多数, 也标, 否则只有它的邮件没有名字, 要靠颜色线猜。设了颜色的账号 (含主登录的) 另在行左边画一条细线。
   */
  const personalCount = accounts.filter((a) => a.isPersonal).length;
  function accountOf(email: EmailSummary): { label?: string; title: string; color?: string } | null {
    const acc = accounts.find((a) => a.id === email.accountId);
    if (!acc) return null;
    const color = accountColor(acc.id, accountLooks);
    const onlyPersonal = acc.isPersonal && !acc.signIn && personalCount === 1;
    const tagged = !onlyPersonal;
    if (!tagged && !color) return null;
    return { label: tagged ? accountLooks[acc.id]?.name || acc.name.split("@")[0] : undefined, title: acc.name, color };
  }

  const showRecipients = !searching && ["sent", "drafts", "scheduled"].includes(currentKind);
  const emptyState =
    viewedAccount && viewedUpstream && !searching ? (
      <UpstreamState name={viewedAccount.name} info={viewedUpstream} />
    ) : syncStatus && viewPending && !searching && (firstSyncRunning || syncStatus.error) ? (
      <MailSyncState status={syncStatus} retrying={retryingSync} onRetry={retryFirstSync} />
    ) : (
      <MailEmptyState kind={currentKind} searching={searching} unreadOnly={unreadOnly} />
    );
  const loadMore = () =>
    // 只列未读的视图里, 留着的已读邮件 (正打开的那封) 服务端的结果里没有, 不计入翻页的起点;
    // 少算只会与已有的重叠 (loadPage 会去重), 多算会漏掉一封。
    void loadPage(unreadOnly ? emails.filter((e) => e.isUnread).length : emails.length, loadToken.current);

  const reading = parseEmailKey(readingKey);
  const composePane = draft && (
    <ComposePane
      key={draftKey}
      accountId={draft.accountId ?? composeAccount}
      draft={draft}
      leaveRef={leaveDraft}
      onPopOut={windows && !compact ? (target) => void popOutCompose(target) : undefined}
      popOutRef={popOutDraft}
      onDraftSaved={windows ? paneDraftSaved : undefined}
      sourcePanel={
        draftSource && !compact && !focusMode
          ? { open: sourceOpen, onToggle: () => toggleSource(!sourceOpen) }
          : undefined
      }
      onClose={() => {
        if (openDraft.current !== draft) return;
        ++intent.current;
        // 从列表打开的草稿: 发送或保存过 (保存是建新删旧) 之后, 这个 id 的草稿已经删掉;
        // 还选中它的话阅读栏会去读它, 显示 "record not found"。发送要等请求返回才关闭, 按当前选中比较。
        if (draft.draftId && draft.accountId) {
          const key = emailKey({ accountId: draft.accountId, id: draft.draftId });
          setSelectedKey((cur) => (cur === key ? "" : cur));
        }
        commitDraft(null);
      }}
      onSent={reload}
    />
  );

  /* ---------- 手机 ---------- */

  function leaveSelection() {
    setSelectMode(false);
    setChecked(new Set());
  }
  const mobileKeys = selecting ? threadRows(emails, flatList).map((r) => emailKey(r.head)) : [];
  // 会话行看整个会话有没有未读, 与行上的未读点一致。
  const checkedThreads = new Set(selecting ? emails.filter((e) => checked.has(emailKey(e))).map((e) => (flatList ? emailKey(e) : threadKey(e))) : []);
  const checkedUnread = selecting && emails.some((e) => e.isUnread && checkedThreads.has(flatList ? emailKey(e) : threadKey(e)));
  // 顶栏的标题: 文件夹名, 下面一行是哪个账号。
  const { base: viewBase, account: viewAccount } = splitViewAccount(unified);
  const titleAccount = accounts.find((a) => a.id === (unified ? viewAccount : accountId));
  const currentBox = mailboxes.find((m) => m.id === mailboxId);
  const listTitle = !unified
    ? currentBox
      ? mailboxLabel(currentBox)
      : t("邮件")
    : openSmart
      ? (smartFolders.folders.find((f) => f.id === openSmart)?.name ?? "")
      : viewBase === UNIFIED_UNREAD
        ? t("未读")
        : mailboxLabel({ kind: viewBase, name: viewBase });
  const listSubtitle = accounts.length < 2 ? "" : titleAccount ? accountName(titleAccount, accountLooks) : t("全部账号");
  // 「全部标为已读」作用的文件夹; 「未读」与筛选文件夹跨多个文件夹, 不提供。
  const unreadBoxes = (
    !compact || (unified && isMixedView(unified))
      ? []
      : unified
        ? accounts
            .filter((a) => !unifiedExcluded.includes(a.id))
            .flatMap((a) => (mailboxesByAccount[a.id] ?? []).filter((m) => m.kind === unified).map((box) => ({ acc: a.id, box })))
        : currentBox
          ? [{ acc: accountId, box: currentBox }]
          : []
  ).filter(({ box }) => box.unreadEmails > 0);

  return (
    <MessageMarksContext.Provider value={marks}>
    <div className="h-full">
      <PaneLayout
        id="mail"
        collapsed={focusMode}
        overlay={
          draftSource && sourceOpen && !compact ? (
            <EmailView
              key={`${draftSource.accountId}/${draftSource.emailId}`}
              accountId={draftSource.accountId}
              emailId={draftSource.emailId}
              mailboxes={mailboxesByAccount[draftSource.accountId] ?? []}
              currentKind={currentKind}
              labels={labelsByAccount[draftSource.accountId] ?? []}
              focusMode={false}
              bodyMode={bodyMode}
              bodyAlwaysLight={bodyAppearance === "light"}
              actions={actionsFor}
              onLoaded={() => {}}
              revision={revision}
              onMarkRead={(id) => markReadIds([emailKey({ accountId: draftSource.accountId, id })], true, false)}
              active={active}
              reference={{ onClose: () => toggleSource(false) }}
            />
          ) : undefined
        }
        mobilePane={mobilePane}
        ownMobileNav
        onMobilePaneChange={setMobileView}
        sidebar={
          <>
            <UserMenu
              username={username}
              onImport={importEmails}
              onShortcuts={() => setShowShortcuts(true)}
              onSignOut={async () => {
                // 有多个登录 (#15) 时要选退出哪一个, 交给设置 → 账户, 那里逐个说明并确认。
                const signIns = (await api.listSignIns().catch(() => [])) ?? [];
                if (signIns.length > 1) {
                  send("navigate", { module: "settings" });
                  setTimeout(() => send("openSettings", { section: "account" }), 0);
                  toast.info(t("有多个登录，请在这里选择要退出或移除的登录"));
                  return;
                }
                await api.signOut();
                clearSessionCaches();
                onSignedOut();
              }}
            />

            {/* 手机上写信是列表右下角的悬浮按钮。 */}
            <div className={compact ? "h-2" : "px-2 pb-2"}>
              {!compact && <Button className={`w-full ${MAIL_SIDEBAR_ROW_HEIGHT}`} size="sm" onClick={() => setDraft({ to: "", cc: "", subject: "", html: "" })}>
                <PenSquare className="size-4" />
                {t("写邮件")}</Button>}
            </div>

            <ScrollArea className="min-h-0 flex-1 px-2 pb-2">
              <MailSidebar
                accounts={accounts}
                looks={accountLooks}
                favorites={favoriteFolders}
                smartFolders={smartFolders.folders}
                mailboxesByAccount={mailboxesByAccount}
                accountId={accountId}
                mailboxId={mailboxId}
                onSelect={(acc, box) => {
                  pickedList.current = true;
                  setUnified("");
                  setAccountId(acc);
                  setMailboxId(box);
                  setMobileView("list");
                }}
                syncing={firstSyncRunning}
                unified={unified}
                onSelectUnified={(v) => {
                  pickedList.current = true;
                  setUnified(v);
                  setMobileView("list");
                }}
                onMailboxesChanged={loadMailboxes}
                onFolderAction={folderAction}
                onExportUnified={exportUnified}
                onDropEmails={dropIds}
              />
            </ScrollArea>
          </>
        }
        list={
          <>
            {compact ? (
              <MobileListHeader
                title={listTitle}
                subtitle={listSubtitle}
                syncing={syncing || firstSyncRunning}
                onSync={() => void sync()}
                onSelect={() => setSelectMode(true)}
                onMarkAllRead={
                  unreadBoxes.length > 0
                    ? () => unreadBoxes.forEach(({ acc, box }) => void folderAction(acc, "markRead", box))
                    : null
                }
                conversations={
                  folderViewKey && !alwaysFlat
                    ? {
                        on: conversations,
                        set: (on) => {
                          setChecked(new Set());
                          setConversations(on);
                        },
                      }
                    : null
                }
                search={{
                  open: searchOpen || searching,
                  query,
                  busy: searching && searchingServer,
                  filterCount,
                  filterOpen,
                  onOpen: () => setSearchOpen(true),
                  onClose: () => {
                    setSearchOpen(false);
                    setFilterOpen(false);
                    setQuery("");
                    setFilters(EMPTY_FILTERS);
                  },
                  onQuery: setQuery,
                  onToggleFilter: () => setFilterOpen((v) => !v),
                  inputRef: searchRef,
                }}
                selection={
                  selecting
                    ? {
                        count: checked.size,
                        all: mobileKeys.length > 0 && mobileKeys.every((k) => checked.has(k)),
                        onAll: () => {
                          setSelectMode(true);
                          setChecked(mobileKeys.every((k) => checked.has(k)) ? new Set() : new Set(mobileKeys));
                        },
                        onCancel: leaveSelection,
                      }
                    : null
                }
              />
            ) : (
            <div className={`${MAIL_TOOLBAR_ROW} gap-2 px-3`}>
              <Checkbox
                aria-label={t("全选")}
                title={t("全选")}
                disabled={emails.length === 0}
                checked={checked.size === 0 ? false : checked.size === emails.length ? true : "indeterminate"}
                onCheckedChange={(v) => setChecked(v === true ? new Set(emails.map(emailKey)) : new Set())}
              />
              <div className="relative min-w-0 flex-1">
                <Search className="text-muted-foreground pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2" />
                <Input
                  ref={searchRef}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      setQuery("");
                      e.currentTarget.blur();
                    }
                  }}
                  placeholder={t("搜索邮件")}
                  className="h-8 pr-16 pl-8"
                  aria-label={t("搜索邮件")}
                />
                <div className="absolute top-1/2 right-1 flex -translate-y-1/2 items-center gap-1">
                  {searching && searchingServer && (
                    <Loader2 className="text-muted-foreground size-3.5 animate-spin" aria-label={t("正在搜索服务器")} />
                  )}
                  {query ? (
                    <button
                      type="button"
                      onClick={() => setQuery("")}
                      aria-label={t("清除搜索")}
                      title={t("清除搜索")}
                      className="text-muted-foreground hover:text-foreground flex size-6 items-center justify-center rounded"
                    >
                      <X className="size-3.5" />
                    </button>
                  ) : (
                    searchHint && (
                      <kbd className="text-muted-foreground border-border pointer-events-none rounded pointer-coarse:hidden border px-1 font-mono text-[10px] leading-4">
                        {searchHint}
                      </kbd>
                    )
                  )}
                  <button
                    type="button"
                    onClick={() => setFilterOpen((v) => !v)}
                    aria-pressed={filterOpen}
                    aria-expanded={filterOpen}
                    aria-label={filterCount > 0 ? t("搜索条件（{0}）", filterCount) : t("搜索条件")}
                    title={filterCount > 0 ? t("搜索条件（{0}）", filterCount) : t("搜索条件")}
                    className={cn(
                      "relative flex size-6 items-center justify-center rounded transition-colors",
                      filterCount > 0 || filterOpen
                        ? "bg-brand-soft text-brand-strong"
                        : "text-muted-foreground hover:text-foreground hover:bg-muted",
                    )}
                  >
                    <Funnel className="size-4" />
                    {filterCount > 0 && <span className="bg-brand-strong absolute top-0.5 right-0.5 size-1.5 rounded-full" />}
                  </button>
                </div>
              </div>

              {/* 只改这个文件夹 (同 Outlook 的「按对话显示 → 此文件夹」); 默认在设置 → 阅读。草稿与定时发送总是逐封, 不给按钮。 */}
              {folderViewKey && !alwaysFlat && (
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-8 shrink-0"
                  onClick={() => {
                    // 多选的单位跟着变 (会话行 ↔ 单封), 原来的勾选对不上新的行。
                    setChecked(new Set());
                    setConversations(!conversations);
                  }}
                  aria-pressed={conversations}
                  aria-label={t("按会话显示")}
                  title={
                    conversations
                      ? t("已按会话显示，点击改为逐封显示（仅此文件夹）")
                      : t("已逐封显示，点击改为按会话显示（仅此文件夹）")
                  }
                >
                  {conversations ? <MessagesSquare className="size-4" /> : <ListIcon className="size-4" />}
                </Button>
              )}
              {scrolledAway ? (
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-8 shrink-0"
                  onClick={() => listScrollRef.current?.scrollTo({ top: 0, behavior: "smooth" })}
                  aria-label={t("回到顶部")}
                  title={t("回到顶部")}
                >
                  <ArrowUpToLine className="size-4" />
                </Button>
              ) : (
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-8 shrink-0"
                  onClick={sync}
                  disabled={syncing || firstSyncRunning}
                  aria-label={t("立即同步")}
                  title={t("立即同步")}
                >
                  {syncing || firstSyncRunning ? <Loader2 className="size-4 animate-spin" /> : <RefreshCw className="size-4" />}
                </Button>
              )}
            </div>
            )}

            {filterOpen && !selecting && (
              <SearchFilterPanel
                filters={filters}
                onChange={(patch) => setFilters((f) => ({ ...f, ...patch }))}
                onClear={() => setFilters(EMPTY_FILTERS)}
                onDone={() => {
                  setFilterOpen(false);
                  // 手机上看结果, 不再把键盘弹出来。
                  if (!compact) searchRef.current?.focus();
                }}
                scope={scopeKind}
                onScope={setSearchScope}
                unifiedView={unified}
                taskFlags={marks.taskFlags}
                hasTags={marks.tags.length > 0}
              />
            )}

            {checked.size > 0 && !compact && (
              <div className="border-border bg-secondary flex shrink-0 items-center gap-0.5 overflow-hidden border-b px-2 py-1 text-sm">
                <span className="mr-auto pl-1 text-xs whitespace-nowrap tabular-nums">{t("已选{0}封", checked.size)}</span>
                <BulkBtn label={t("标为已读")} onClick={() => markRowsRead([...checked], true)}>
                  <MailOpen />
                </BulkBtn>
                <BulkBtn label={t("归档")} onClick={() => onRows([...checked], false, archiveIds)}>
                  <Archive />
                </BulkBtn>
                <BulkBtn label={currentKind === "trash" ? t("彻底删除") : t("删除")} onClick={() => deleteRows([...checked])}>
                  <Trash2 />
                </BulkBtn>
                <BulkBtn label={t("作为附件转发")} onClick={() => forwardAsAttachments([...checked])}>
                  <Forward />
                </BulkBtn>
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button variant="ghost" size="icon" className="size-7 [&_svg]:size-4" title={t("更多")} aria-label={t("更多批量操作")}>
                      <MoreHorizontal />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-52">
                    <DropdownMenuItem onSelect={() => markReadIds([...checked], false)}>
                      <MailIcon className="size-4" />
                      {t("标为未读")}</DropdownMenuItem>
                    {marks.taskFlags ? (
                      // 旗标模式下改的是 $flagged 与 $completed 两个, 不能走星标 (只改 $flagged)。
                      <TaskFlagItems state={null} onSet={(st) => taskFlagIds([...checked], st)} Item={DropdownMenuItem} />
                    ) : (
                      <>
                        <DropdownMenuItem onSelect={() => flagIds([...checked], true)}>
                          <Star className="size-4" />
                          {t("加星标")}</DropdownMenuItem>
                        <DropdownMenuItem onSelect={() => flagIds([...checked], false)}>
                          <Star className="size-4" />
                          {t("取消星标")}</DropdownMenuItem>
                      </>
                    )}
                    <DropdownMenuItem onSelect={() => onRows([...checked], false, exportKeys)}>
                      <Download className="size-4" />
                      {t("导出为 .zip")}</DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => onRows([...checked], false, (keys) => junkIds(keys, currentKind !== "junk"))}>
                      <ShieldAlert className="size-4" />
                      {currentKind === "junk" ? t("不是垃圾邮件") : t("标记为垃圾邮件")}
                    </DropdownMenuItem>
                    {/* 文件夹属于各自的账号, 多选跨账号时没有共同的目标文件夹。 */}
                    {checkedAccount && (
                      <DropdownMenuSub>
                        <DropdownMenuSubTrigger>
                          <FolderInput className="size-4" />
                          {t("移动到")}</DropdownMenuSubTrigger>
                        <DropdownMenuSubContent className="max-h-80 w-52 overflow-y-auto">
                          {(mailboxesByAccount[checkedAccount] ?? [])
                            .filter(
                              (m) => m.id !== listBoxOf(checkedAccount) && m.kind !== "drafts" && m.kind !== "scheduled",
                            )
                            .map((m) => (
                              <DropdownMenuItem key={m.id} onSelect={() => onRows([...checked], false, (keys) => moveIds(keys, checkedAccount, m.id))}>
                                <span className="truncate">{mailboxLabel(m)}</span>
                              </DropdownMenuItem>
                            ))}
                        </DropdownMenuSubContent>
                      </DropdownMenuSub>
                    )}
                  </DropdownMenuContent>
                </DropdownMenu>
                <BulkBtn label={t("取消选择")} onClick={() => setChecked(new Set())}>
                  <X />
                </BulkBtn>
              </div>
            )}

            <div className="relative min-h-0 flex-1">
              {/* 手机上「写邮件」浮在列表右下角, 拇指够得着; 搜索与多选时让开。 */}
              {compact && !selecting && !searchOpen && !searching && (
                <Button
                  size="icon"
                  className="absolute right-4 bottom-4 z-20 size-14 rounded-full shadow-lg"
                  onClick={() => setDraft({ to: "", cc: "", subject: "", html: "" })}
                  aria-label={t("写邮件")}
                >
                  <PenSquare className="size-6" />
                </Button>
              )}
              {compact ? (
                <MobileEmailList
                  key={viewKey}
                  emails={emails}
                  selectedKey={selectedKey}
                  loading={loading}
                  hasMore={hasMore && !searching}
                  flat={flatList}
                  dateGroups={dateGroups}
                  showRecipients={showRecipients}
                  emptyState={emptyState}
                  selecting={selecting}
                  checked={checked}
                  onToggleCheck={(key) => checkEmail(key, { shift: false, ctrl: false, row: false })}
                  onStartSelect={(key) => {
                    setSelectMode(true);
                    setChecked(new Set([key]));
                  }}
                  onOpen={(key) => openFromList(key)}
                  onDelete={(key) => deleteRows([key])}
                  onArchive={
                    ["archive", "drafts", "scheduled", "trash"].includes(currentKind)
                      ? undefined
                      : (key) => onRows([key], false, archiveIds)
                  }
                  onSetRead={(key, read) => markRowsRead([key], read)}
                  onRefresh={sync}
                  onLoadMore={loadMore}
                  onScrollContainer={setListScrollEl}
                  onScrolledAway={setScrolledAway}
                  whereOf={searching ? whereOf : undefined}
                  accountOf={searching || unified ? accountOf : undefined}
                />
              ) : (
              <EmailList
                onScrollContainer={setListScrollEl}
                onScrolledAway={setScrolledAway}
                whereOf={searching ? whereOf : undefined}
                accountOf={searching || unified ? accountOf : undefined}
                showRecipients={showRecipients}
                flat={flatList}
                dateGroups={dateGroups}
                navRef={listNav}
                checked={checked}
                onCheck={checkEmail}
                // 拖到侧栏文件夹上移动; 已计划的邮件不移动。
                draggable={currentKind !== "scheduled"}
                emails={emails}
                selectedKey={selectedKey}
                loading={loading}
                emptyState={emptyState}
                hasMore={hasMore && !searching}
                onSelect={openFromList}
                onOpen={windows ? (email) => void openInWindow(email) : undefined}
                onLoadMore={loadMore}
                onToggleFlag={toggleFlag}
                onDelete={(email, member) => deleteRows([emailKey(email)], { single: member })}
                overlay={overlay}
                rowMenu={(email, row, member) => (
                  <EmailContextMenu
                    email={email}
                    checked={checked}
                    mailboxes={mailboxesByAccount[email.accountId] ?? []}
                    mailboxId={boxOf(email)}
                    currentKind={currentKind}
                    knownLabels={labelsByAccount[email.accountId] ?? []}
                    conversation={!member && !flatList && !!email.threadId && (email.threadCount ?? 0) >= 2}
                    actions={member ? menuActions : threadMenuActions}
                  >
                    {row}
                  </EmailContextMenu>
                )}
              />
              )}
            </div>
            {selecting && (
              <MobileSelectionBar
                keys={[...checked]}
                emails={emails.filter((e) => checked.has(emailKey(e)))}
                unread={checkedUnread}
                currentKind={currentKind}
                accountId={checkedAccount}
                mailboxes={mailboxesByAccount[checkedAccount] ?? []}
                mailboxId={listBoxOf(checkedAccount)}
                knownLabels={labelsByAccount[checkedAccount] ?? []}
                actions={{ ...threadMenuActions, flag: flagIds }}
                onDone={leaveSelection}
              />
            )}
          </>
        }
        detail={
          <div className="h-full">
            {draft && !compact ? (
              composePane
            ) : fileEmail && !selectedKey ? (
              <EmailView
                key={fileEmail.detail.id}
                accountId={fileEmail.detail.accountId}
                emailId={fileEmail.detail.id}
                mailboxes={[]}
                currentKind=""
                labels={[]}
                focusMode={focusMode}
                bodyMode={bodyMode}
                bodyAlwaysLight={bodyAppearance === "light"}
                actions={fileActions}
                onLoaded={() => {}}
                revision={revision}
                onMarkRead={() => {}}
                active={active}
                file={{ name: fileEmail.name, onClose: closeFileEmail }}
              />
            ) : readingKey ? (
              <EmailView
                key={readingKey}
                accountId={reading.accountId}
                emailId={reading.id}
                mailboxes={mailboxesByAccount[reading.accountId] ?? []}
                currentKind={currentKind}
                labels={labelsByAccount[reading.accountId] ?? []}
                focusMode={focusMode}
                bodyMode={bodyMode}
                bodyAlwaysLight={bodyAppearance === "light"}
                actions={actionsFor}
                onLoaded={(e) => {
                  currentEmail.current = e;
                }}
                revision={revision}
                onOpenEmail={(member) => openFromList(emailKey(member), member)}
                onMarkRead={(id) => markReadIds([emailKey({ accountId: reading.accountId, id })], true, false)}
                active={active}
              />
            ) : (
              <div className="text-muted-foreground relative flex h-full items-center justify-center text-sm">
                <div aria-hidden="true" className="titlebar absolute inset-x-0 top-0 hidden h-12 [.mac_&]:block [.win_&]:block" />
                {t("选择一封邮件")}
              </div>
            )}
          </div>
        }
      />

      {compact && (
        <MobilePage open={!!draft} from="up" onBack={() => void setDraft(null)} className="mobile-surface">
          {composePane}
        </MobilePage>
      )}
      <SourceDialog target={sourceTarget} onClose={() => setSourceTarget(null)} />
      <ShortcutsDialog open={showShortcuts} onClose={() => setShowShortcuts(false)} />
    </div>
    </MessageMarksContext.Provider>
  );
}

function BulkBtn({ label, onClick, children }: { label: string; onClick: () => void; children: React.ReactNode }) {
  useI18n();
  return (
    <Button variant="ghost" size="icon" className="size-7 [&_svg]:size-4" title={label} aria-label={label} onClick={onClick}>
      {children}
    </Button>
  );
}

function addressesOf(list: { name?: string; email?: string }[] | undefined): string {
  if (!list) return "";
  return list
    .map((a) => (a.name ? `${a.name} <${a.email}>` : (a.email ?? "")))
    .filter(Boolean)
    .join(", ");
}

/** 已经带前缀的主题不再叠加，否则长回复链会变成 Re: Re: Re:。 */
function withPrefix(prefix: "Re:" | "Fwd:", subject: string): string {
  const re = prefix === "Re:" ? /^re\s*:/i : /^(fwd?|转发)\s*[:：]/i;
  if (re.test(subject.trim())) return subject;
  return `${prefix} ${subject}`;
}

/** 原邮件里被正文 cid: 引用的内嵌图片, 回复、转发时随信带上。 */
function inlinePartsOf(email: EmailDetail) {
  return (email.attachments ?? [])
    .filter((a) => a.cid && a.inline)
    .map((a) => ({ blobId: a.blobId, type: a.type, name: a.name || a.cid, cid: a.cid }));
}

/**
 * 回复、转发时优先用的发件地址: 原邮件寄到的地址(收件人、抄送、密送), 最后是发件人
 * (回复自己发出的邮件时沿用当时的身份)。对方的地址不会是自己的身份, 匹配时自然跳过。
 */
function fromCandidatesOf(email: EmailDetail): string[] {
  return [...(email.to ?? []), ...(email.cc ?? []), ...(email.bcc ?? []), ...(email.from ?? [])]
    .map((a) => a.email ?? "")
    .filter(Boolean);
}

/** 原邮件正文转成可以引用的 HTML。 */
function originalHtml(email: EmailDetail): string {
  return email.bodyHtml || textToHtml(email.bodyText || "");
}

/*
 * 引用原邮件的内联样式(发出去的邮件里只有内联样式可靠)。与 rust-core/src/app/mcp_tools_compose.rs 的 QUOTE_* 常量一致。
 * 不写 color / background: 带配色的邮件在暗色主题下会被整封按亮色渲染(hasOwnColors), 灰度用 opacity。
 */
const QUOTE_STYLE = "margin-top:24px";
const QUOTE_META_STYLE = "font-size:13px;opacity:.65;margin:0 0 8px";
const QUOTE_BLOCK_STYLE = "margin:0;padding:0 0 0 12px;border-left:3px solid #d0d7de";
const FORWARD_META_STYLE = "font-size:13px;line-height:1.7;opacity:.7;margin:0 0 12px;padding:10px 0 0;border-top:1px solid #d0d7de";

export function replyDraft(accountId: string, email: EmailDetail, all: boolean): ComposeDraft {
  // References 应是原邮件的 References 加上它自己的 Message-ID。本地没存完整链，
  // 用 In-Reply-To + Message-ID 近似，足够对方客户端把回复挂进线程。
  const refs = [email.inReplyTo, email.messageId].filter(Boolean) as string[];
  const intro = t("在 {0}，{1} 写道：", fullDate(email.receivedAt), displayAddressList(email.from));
  const to = email.replyTo?.length ? email.replyTo : email.from;
  // 抄送去掉已在收件人里的与重复的地址; 自己的地址由写信面板按发件身份去掉(这里还不知道身份)。
  const seen = new Set((to ?? []).map((a) => a.email?.toLowerCase()));
  const cc = [...(email.to ?? []), ...(email.cc ?? [])].filter((a) => {
    const key = a.email?.toLowerCase();
    if (!key || seen.has(key)) return false;
    seen.add(key);
    return true;
  });
  return {
    to: addressesOf(to),
    cc: all ? addressesOf(cc) : "",
    dropOwnFromCc: all,
    original: {
      from: email.from?.[0]?.email ?? "",
      to: addressesOf(email.to),
      cc: all ? addressesOf(email.cc) : "",
    },
    subject: withPrefix("Re:", email.subject),
    html: "",
    quoteHtml: `<div class="czl-quote" style="${QUOTE_STYLE}"><div style="${QUOTE_META_STYLE}">${escapeHtml(intro)}</div><blockquote style="${QUOTE_BLOCK_STYLE}">${originalHtml(email)}</blockquote></div>`,
    inReplyTo: email.messageId,
    references: refs,
    replyTo: { accountId, emailId: email.id },
    inlineParts: inlinePartsOf(email),
    fromCandidates: fromCandidatesOf(email),
    accountId,
  };
}

export function forwardDraft(email: EmailDetail, accountId: string): ComposeDraft {
  const header = [
    t("-------- 转发的邮件 --------"),
    t("发件人：{0}", displayAddressList(email.from)),
    t("时间：{0}", fullDate(email.receivedAt)),
    t("收件人：{0}", displayAddressList(email.to)),
    t("主题：{0}", email.subject),
  ]
    .map(escapeHtml)
    .join("<br>");
  return {
    to: "",
    cc: "",
    subject: withPrefix("Fwd:", email.subject),
    html: "",
    quoteHtml: `<div class="czl-quote" style="${QUOTE_STYLE}"><div style="${FORWARD_META_STYLE}">${header}</div>${originalHtml(email)}</div>`,
    inlineParts: inlinePartsOf(email),
    // 普通转发带上原邮件的附件，引用服务器上已有的 blob，无需重新上传。
    attachments: (email.attachments ?? [])
      .filter((a) => !a.inline)
      .map((a) => ({ blobId: a.blobId, type: a.type, name: a.name, size: a.size })),
    fromCandidates: fromCandidatesOf(email),
    forwardOf: { accountId, emailId: email.id },
    accountId,
  };
}

/** 作为附件转发: 原邮件的 blob 就是完整的 RFC 5322 原文，直接引用，无需下载再上传。 */
export function forwardAsAttachmentDraft(email: EmailDetail, accountId: string): ComposeDraft {
  return {
    accountId,
    to: "",
    cc: "",
    subject: withPrefix("Fwd:", email.subject),
    html: "",
    attachments: [{ blobId: email.blobId, type: "message/rfc822", name: `${email.subject || "email"}.eml`, size: email.size }],
    fromCandidates: fromCandidatesOf(email),
    forwardOf: { accountId, emailId: email.id },
  };
}

/** Message-ID 去掉尖括号与空白后比较; 解析后的邮件头一般已不带尖括号。 */
function normalizeMessageId(id: string | undefined): string {
  return (id ?? "").trim().replace(/^<|>$/g, "");
}

/**
 * 回复这封邮件、还没发出的草稿: 同一会话里 In-Reply-To 等于这封 Message-ID 的草稿,
 * 不在回收站/垃圾邮件里, 有多封时取最新的。没有返回 null。
 * 草稿正文读不到时抛错: 空正文接着写, 自动保存会把草稿里写好的内容冲掉, 调用方应改为新建回复。
 */
export async function findReplyDraft(email: EmailDetail, boxes: Mailbox[]): Promise<EmailDetail | null> {
  const target = normalizeMessageId(email.messageId);
  if (!target || !email.threadId || email.isDraft) return null;
  const discarded = new Set(boxes.filter((m) => m.kind === "trash" || m.kind === "junk").map((m) => m.id));
  const candidates = ((await api.threadEmails(email.accountId, email.id)) ?? [])
    .filter((m) => m.isDraft && m.id !== email.id && !(m.mailboxIds ?? []).some((id) => discarded.has(id)))
    .sort((a, b) => new Date(b.receivedAt).getTime() - new Date(a.receivedAt).getTime());
  for (const c of candidates) {
    let d = await api.getEmail(c.accountId, c.id);
    if (normalizeMessageId(d.inReplyTo) !== target) continue;
    if (!d.bodyFetched) d = await api.fetchBody(c.accountId, c.id);
    if (!d.bodyFetched) throw new Error("draft body not available");
    return d;
  }
  return null;
}

/**
 * 续编的回复草稿对应的原邮件: 同一会话里 Message-ID 等于草稿 In-Reply-To 的那封, 从新到旧找。
 * 会话一般只有几封, 逐封读本地缓存。没有返回 null。
 */
export async function findOriginal(draft: EmailDetail): Promise<EmailRef | null> {
  const target = normalizeMessageId(draft.inReplyTo);
  if (!target || !draft.threadId) return null;
  const members = ((await api.threadEmails(draft.accountId, draft.id)) ?? [])
    .filter((m) => !m.isDraft)
    .sort((a, b) => new Date(b.receivedAt).getTime() - new Date(a.receivedAt).getTime());
  for (const m of members) {
    const d = await api.getEmail(m.accountId, m.id);
    if (normalizeMessageId(d.messageId) === target) return { accountId: m.accountId, emailId: m.id };
  }
  return null;
}

type EmailRef = { accountId: string; emailId: string };

// 对照原邮件开着还是关着, 只记本机 (跟着这台机器的屏幕宽度走)。默认开。
const SOURCE_PANEL_KEY = "czlmail.compose.sourcePanel";

function readSourcePanel(): boolean {
  try {
    return localStorage.getItem(SOURCE_PANEL_KEY) !== "0";
  } catch {
    return true;
  }
}

function writeSourcePanel(open: boolean) {
  try {
    localStorage.setItem(SOURCE_PANEL_KEY, open ? "1" : "0");
  } catch {
    // 隐私窗口等环境下写不进去, 只是不记忆。
  }
}

/**
 * 把草稿里引用的本地 .eml 部件 (附件、内嵌图片) 上传到写信账号, 换成服务器上的 blob。没有这类部件时原样返回。
 */
async function uploadFileParts(d: ComposeDraft): Promise<ComposeDraft> {
  const acc = d.accountId ?? "";
  const atts = d.attachments ?? [];
  const inline = d.inlineParts ?? [];
  const refs = [
    ...atts.map((a) => main.AttachmentRef.createFrom({ blobId: a.blobId, type: a.type, name: a.name, cid: "" })),
    ...inline.map((p) => main.AttachmentRef.createFrom({ blobId: p.blobId, type: p.type, name: p.name, cid: p.cid })),
  ];
  if (!refs.some((r) => r.blobId.startsWith("eml:"))) return d;
  const moved = (await api.transferAttachments(acc, acc, refs)) ?? [];
  if (moved.length !== refs.length) throw new Error(t("没能把邮件原文搬到写信的账号"));
  return {
    ...d,
    attachments: atts.map((a, i) => ({ ...a, blobId: moved[i].blobId })),
    inlineParts: inline.map((p, i) => ({ ...p, blobId: moved[atts.length + i].blobId })),
  };
}

/** 打开已有草稿继续编辑。 */
export function draftFromEmail(email: EmailDetail, accountId: string): ComposeDraft {
  const { body, quote, signature } = email.bodyHtml
    ? splitDraftHtml(email.bodyHtml)
    : { body: textToEditorHtml(email.bodyText || ""), quote: "", signature: undefined };
  return {
    to: addressesOf(email.to),
    cc: addressesOf(email.cc),
    bcc: addressesOf(email.bcc),
    subject: email.subject,
    html: body,
    quoteHtml: quote || undefined,
    signatureHtml: signature,
    inReplyTo: email.inReplyTo || undefined,
    attachments: (email.attachments ?? [])
      .filter((a) => !a.inline)
      .map((a) => ({ blobId: a.blobId, type: a.type, name: a.name, size: a.size })),
    draftId: email.id,
    inlineParts: inlinePartsOf(email),
    // 草稿的发件人就是当时选的身份, 续编时不换成默认身份。
    fromCandidates: (email.from ?? []).map((a) => a.email ?? "").filter(Boolean),
    accountId,
  };
}
