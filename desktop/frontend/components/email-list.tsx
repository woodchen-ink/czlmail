"use client";

import { dateLocale, t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import {
  Fragment,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  Check,
  ChevronRight,
  Paperclip,
  Pin,
  Trash2,
} from "lucide-react";

import { ScrollArea } from "@/components/ui/scroll-area";
import { SenderAvatar } from "@/components/sender-avatar";
import { SignatureMark } from "@/components/signature-badge";
import { FlagButton, TagChips, TagDots } from "@/components/message-tags";
import { Checkbox } from "@/components/ui/checkbox";
import { AttachmentChips, OtpChip } from "@/components/email-chips";
import { dragListedAttachmentOut } from "@/lib/attachment-drag";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";
import { SELECTED_ROW } from "@/lib/selection";
import { displayAddressList, listDate } from "@/lib/format";
import { api, type EmailSummary } from "@/lib/api";
import { emailKey } from "@/lib/email-key";
import { threadKey, threadRows, type ThreadRow } from "@/lib/thread-rows";
import { dateGroups as groupRowsByDate, type DateGroupKey } from "@/lib/date-groups";
import { endEmailDrag, onEmailDrag, startEmailDrag } from "@/lib/email-drag";

/**
 * 键盘移动到的一行。member: 展开会话里的一封 (操作只作用于它), 否则是会话行 (代表整个会话)。
 * 会话行那封在展开区里也有一行, 两者键相同, 只有列表知道停在哪一行。
 */
export interface NavTarget {
  email: EmailSummary;
  member: boolean;
}

/** 列表交给 mail-shell 的键盘移动接口: 屏幕上有哪些行 (展开会话里的往来) 只有列表知道。 */
export interface ListNav {
  /**
   * 从选中的那封往下 (delta = 1) 或往上 (-1) 移一行, 返回那一行; 落在会话行上时像点击一样展开它。
   * selected: 选中的那封不在列表里时 (展开区里别的文件夹的), 由调用方给出, 用来找它所在的会话行。
   * later: 选中的会话行刚展开、成员还没读回来时往下走, 先返回 null, 成员到了再用第一封调它。
   */
  move(
    selectedKey: string,
    delta: number,
    selected?: { accountId: string; threadId?: string; id: string } | null,
    later?: (target: NavTarget) => void,
  ): NavTarget | null;
  /**
   * 展开 (open) 或收起选中的那封所在的会话。收起时选中的是会话里的一封, 返回会话行那封, 选中回到会话行;
   * 其余情况返回 null, 选中不变。
   */
  setOpen(
    selectedKey: string,
    open: boolean,
    selected?: { accountId: string; threadId?: string; id: string } | null,
  ): EmailSummary | null;
  /**
   * Home/End、PgUp/PgDn: 从 from 所在的会话行往上 (dir = -1) 或往下 (1) 跳一屏 (page), 或跳到列表头/尾 (edge),
   * 只落在会话行上。返回目标行的那封; open: 像点击一样展开它 (只移动焦点、扩展多选时不展开)。
   */
  jump(from: string, kind: "page" | "edge", dir: 1 | -1, open: boolean): EmailSummary | null;
  /** 会话行的键, 按屏幕上的顺序 (多选的单位是会话行, 展开区里的往来不参加多选)。 */
  rowKeys(): string[];
  /** 把焦点移到某一行并滚进视野, 选中不变 (Shift/Ctrl+方向键移动的焦点行, 同资源管理器的焦点框)。 */
  focusRow(key: string): void;
}

interface Props {
  emails: EmailSummary[];
  /** 选中邮件的「账号/id」键(见 lib/email-key)。 */
  selectedKey: string;
  loading: boolean;
  hasMore: boolean;
  /** member: 展开会话里的成员行传自己的摘要, 它不在 emails 里 (调用方要据此认出草稿)。 */
  onSelect: (key: string, member?: EmailSummary) => void;
  /** 双击一行: 在新窗口中打开 (同 Outlook)。 */
  onOpen?: (email: EmailSummary) => void;
  onLoadMore: () => void;
  onToggleFlag: (email: EmailSummary) => void;
  /** member: 展开会话里的成员行 (只删这一封); 会话行删除的是整个会话, 由调用方决定。 */
  onDelete?: (email: EmailSummary, member?: boolean) => void;
  /** 多选的邮件键。 */
  checked?: Set<string>;
  /**
   * 勾选一行, 同 Windows 资源管理器 / Outlook: shift 选区间, ctrl (⌘) 加选或取消一行;
   * row: 点的是行本身 (带修饰键), 而不是头像或勾选框。
   */
  onCheck?: (key: string, how: { shift: boolean; ctrl: boolean; row: boolean }) => void;
  /** 触屏 (窄屏): 有多选时点行切换勾选而不是打开; 桌面上点行总是只选中这一封, 同 Outlook。 */
  toggleOnClick?: boolean;
  /** 给行套上右键菜单。member: 展开会话里的成员行, 否则是代表整个会话的会话行。 */
  rowMenu?: (email: EmailSummary, row: React.ReactElement, member?: boolean) => React.ReactElement;
  /**
   * 给读回来的会话成员套上外壳里还没提交完的乐观更新(删除、已读、星标)。
   * 展开区里的邮件不一定在 emails 里(如已发送的回复), 外壳改不到它们, 只能在这里套。
   */
  overlay?: (list: EmailSummary[]) => EmailSummary[];
  /** 滚动容器挂载/卸载时回调, 供外部回到顶部。 */
  onScrollContainer?: (el: HTMLDivElement | null) => void;
  /** 滚动超过一屏(或回到一屏以内)时回调。 */
  onScrolledAway?: (away: boolean) => void;
  /** 给出时每行标出来源(搜索结果所在文件夹、统一视图里的账号), 返回空串不标。 */
  whereOf?: (email: EmailSummary) => string;
  /** 统一视图与搜索里邮件所属的邮箱: label 是头像下方的小标记 (没有就不标), color 是账号颜色 (行左边一条细线); 返回 null 都不标。 */
  accountOf?: (email: EmailSummary) => { label?: string; title: string; color?: string } | null;
  /** 已发送、草稿等文件夹: 头像与名字显示收件人, 发件人都是自己。 */
  showRecipients?: boolean;
  /**
   * 给选中行铺底色, 默认开。窄屏 (手机) 列表与正文一次只显示一栏, 返回列表后
   * 选中行的底色看起来像点按后没褪掉, 由调用方关掉; 选中键照常用于滚动定位。
   */
  highlightSelected?: boolean;
  /** 列表为空时代替「没有邮件」显示的内容 (首次同步还没做完时的进度)。 */
  emptyState?: React.ReactNode;
  /** 行可以拖到侧栏的文件夹上移动 (见 lib/email-drag)。 */
  draggable?: boolean;
  /**
   * 每封邮件各占一行, 不按会话合并、不能展开 (草稿、定时发送: 每封是一件单独待处理的事,
   * 同 Outlook; 合并后较早的草稿藏在会话行下面, 展开区又混进收发的往来)。
   */
  flat?: boolean;
  /** 按日期分组 (今天、昨天、上周……), 同 Outlook; 组可以收起 (设置 → 阅读)。 */
  dateGroups?: boolean;
  /** 上下键 / J/K 由 mail-shell 的全局快捷键处理, 通过它问列表下一行是哪封。 */
  navRef?: React.Ref<ListNav>;
}

export function EmailList({
  emails,
  selectedKey,
  loading,
  hasMore,
  highlightSelected = true,
  onSelect,
  onOpen,
  onLoadMore,
  onToggleFlag,
  onDelete,
  checked,
  onCheck,
  toggleOnClick = false,
  rowMenu,
  overlay,
  onScrollContainer,
  onScrolledAway,
  whereOf,
  accountOf,
  showRecipients,
  emptyState,
  draggable = false,
  flat = false,
  dateGroups = false,
  navRef,
}: Props) {
  useI18n();
  // 正被拖走的邮件键: 这些行变淡, 看得出拖的是哪几封。
  const [dragging, setDragging] = useState<Set<string>>(new Set());
  useEffect(() => onEmailDrag((items) => setDragging(new Set(items?.map((i) => i.key) ?? []))), []);
  // 拖的行在多选里时拖走整个多选, 否则只拖这一行 (与右键菜单作用于谁一致):
  // 会话行代表整个会话, member (展开区里的一封) 只有它自己。
  const dragProps = (email: EmailSummary, member = false) =>
    draggable
      ? {
          draggable: true,
          onDragStart: (e: React.DragEvent) => {
            const sel = checked ?? new Set<string>();
            const batch = sel.has(emailKey(email)) && sel.size > 1;
            if (batch) startEmailDrag(e, emails.filter((m) => sel.has(emailKey(m))));
            else startEmailDrag(e, [email], member);
          },
          onDragEnd: endEmailDrag,
        }
      : {};
  const sentinelRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const setScrollEl = useCallback(
    (el: HTMLDivElement | null) => {
      scrollRef.current = el;
      onScrollContainer?.(el);
    },
    [onScrollContainer],
  );

  // 骨架屏与空列表时没有滚动容器, 切换文件夹后容器重新挂载在顶部; 列表每次变化都重新报一次。
  const reportScroll = useCallback(() => {
    const el = scrollRef.current;
    onScrolledAway?.(!!el && el.scrollTop > el.clientHeight);
  }, [onScrolledAway]);
  useEffect(reportScroll, [reportScroll, emails, loading]);
  const wrapRow: NonNullable<Props["rowMenu"]> = rowMenu ?? ((_, row) => row);
  const applyOverlay = overlay ?? ((list: EmailSummary[]) => list);
  // 同一时间只展开一个会话, 键为「账号/会话 id」(统一视图里不同账号的会话 id 可能相同)。
  const [expanded, setExpanded] = useState("");
  const [threads, setThreads] = useState<Record<string, EmailSummary[]>>({});

  const allRows = useMemo(() => threadRows(emails, flat), [emails, flat]);
  // 日期分组: 收起的组只留组标题, 组里的行既不显示也不参与键盘移动与多选范围 (rows 只含看得见的行)。
  const [collapsedGroups, setCollapsedGroups] = useState<Set<DateGroupKey>>(new Set());
  // 日界: 列表开着跨过零点时「今天」「昨天」要跟着换, 不等下一次重新加载。
  const [today, setToday] = useState(() => new Date().toDateString());
  useEffect(() => {
    if (!dateGroups) return;
    let timer: ReturnType<typeof setTimeout>;
    const arm = () => {
      const now = new Date();
      const next = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
      // 多等一秒: 定时器早到几毫秒时日期还没变。电脑睡过零点后醒来, 到期的定时器会立刻触发。
      timer = setTimeout(() => {
        setToday(new Date().toDateString());
        arm();
      }, next.getTime() - now.getTime() + 1000);
    };
    arm();
    // 窗口从后台回来时也核对一次 (睡眠期间定时器不一定准)。
    const onVisible = () => document.visibilityState === "visible" && setToday(new Date().toDateString());
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [dateGroups]);
  const groupOfRow = useMemo(
    () => (dateGroups ? groupRowsByDate(allRows, (r) => r.head.receivedAt, (r) => r.head.isPinned, new Date()) : null),
    // today: 只为跨过零点时重算。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [allRows, dateGroups, today],
  );
  const rows = useMemo(
    () => (groupOfRow ? allRows.filter((_, i) => !collapsedGroups.has(groupOfRow[i])) : allRows),
    [allRows, groupOfRow, collapsedGroups],
  );
  const items = useMemo(() => {
    if (!groupOfRow) return allRows.map((row) => ({ row }) as ListItem);
    const out: ListItem[] = [];
    let header = null as { header: DateGroupKey; count: number; at: number } | null;
    for (let i = 0; i < allRows.length; i++) {
      const group = groupOfRow[i];
      if (header?.header !== group) {
        header = { header: group, count: 0, at: i };
        out.push(header);
      }
      header.count++;
      if (!collapsedGroups.has(group)) out.push({ row: allRows[i] });
    }
    return out;
  }, [allRows, groupOfRow, collapsedGroups]);
  const toggleGroup = useCallback(
    (group: DateGroupKey) =>
      setCollapsedGroups((prev) => {
        const next = new Set(prev);
        if (!next.delete(group)) next.add(group);
        return next;
      }),
    [],
  );
  // 选中的邮件 (如键盘、打开通知) 落在收起的组里时展开那一组, 否则选中的行看不见。
  useEffect(() => {
    if (!groupOfRow || !selectedKey) return;
    const i = allRows.findIndex((r) => emailKey(r.head) === selectedKey);
    const group = i >= 0 ? groupOfRow[i] : undefined;
    // eslint-disable-next-line react-hooks/set-state-in-effect -- 只在选中换了时跟着展开, 不是派生状态。
    if (group && collapsedGroups.has(group)) toggleGroup(group);
    // 只看选中的变化: 用户收起选中那一组时不能立刻又展开。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedKey]);


  // 列表刷新(新邮件到达、标记已读)后, 展开的会话重新读取。
  // 按会话行代表的那封读取: 它在回收站之外时, 删到回收站的往来不再列出。
  useEffect(() => {
    if (!expanded) return;
    const head = rows.find((r) => threadKey(r.head) === expanded)?.head;
    if (!head) return;
    let cancelled = false;
    api
      .threadEmails(head.accountId, head.id)
      .catch(() => [])
      .then((list) => {
        if (!cancelled) setThreads({ [expanded]: applyOverlay(list ?? []) });
      });
    return () => {
      cancelled = true;
    };
    // expanded 变化由 expandThread 自己读取, 这里只跟随列表刷新。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [emails]);

  function toggleThread(email: EmailSummary) {
    if (expanded === threadKey(email)) setExpanded("");
    else expandThread(email);
  }

  // 打开一行时只留它自己的会话展开: 是多封的会话就展开(会话行只代表最新一封, 不展开就看不到
  // 也不会去点较早的未读), 单封邮件则收起之前展开的会话。
  async function expandThread(email: EmailSummary) {
    const key = threadKey(email);
    if (expanded === key) return;
    if (flat || !email.threadId || (email.threadCount ?? 0) < 2) {
      setExpanded("");
      return;
    }
    setExpanded(key);
    // 先显示上次读到的成员, 再重新读一次: 会话收起期间可能多了往来 (例如离开写信面板时存下的草稿),
    // 那时的列表刷新不会重读收起的会话。
    const list = (await api.threadEmails(email.accountId, email.id).catch(() => [])) ?? [];
    setThreads((prev) => ({ ...prev, [key]: applyOverlay(list) }));
  }

  /** 键盘移动前焦点在列表的某一行上: 那一行随会话收起被卸掉时, 焦点仍要跟到新选中的行。 */
  const keyboardInList = useRef(false);
  // 键盘上下移动按屏幕上的行走, 同 Outlook: 落到会话行就展开它 (与点击一样, 同时收起别的会话),
  // 展开的会话里逐封走, 包括别的文件夹里的往来。会话行代表的那封在展开区里也有一行, 不重复走。
  // 刚展开、成员还没读回来的会话上按 ↓: 记下来, 成员到了再走到第一封, 否则连按时直接跳过整个会话。
  const pendingStep = useRef<{ from: string; thread: string; later: (target: NavTarget) => void } | null>(null);
  useEffect(() => {
    const p = pendingStep.current;
    if (!p || threads[p.thread] === undefined) return;
    pendingStep.current = null;
    if (p.from !== selectedKey || expanded !== p.thread) return;
    const head = rows.find((r) => threadKey(r.head) === p.thread)?.head;
    const first = [...threads[p.thread]].reverse().find((m) => !head || emailKey(m) !== emailKey(head));
    if (first) p.later({ email: first, member: true });
    // 只在成员读回来时接着走。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [threads]);

  /** 选中的邮件在列表上的那一行; 是会话里较早的一封时, 列表上只有代表整个会话的那一行。 */
  const rowOf = useCallback(
    (key: string): HTMLElement | null => {
      const root = scrollRef.current;
      if (!root) return null;
      const find = (k: string) => root.querySelector<HTMLElement>(`[data-email-key="${CSS.escape(k)}"]`);
      const target = emails.find((e) => emailKey(e) === key);
      const tk = target ? threadKey(target) : "";
      const head = tk ? rows.find(({ head: h }) => threadKey(h) === tk)?.head : undefined;
      return find(key) ?? (head ? find(emailKey(head)) : null);
    },
    [emails, rows],
  );

  useImperativeHandle(navRef, () => ({
    move(selectedKey, delta, selected, later) {
      pendingStep.current = null;
      keyboardInList.current = !!scrollRef.current?.contains(document.activeElement);
      const visible: { email: EmailSummary; head: boolean }[] = [];
      for (const { head } of rows) {
        visible.push({ email: head, head: true });
        const tk = threadKey(head);
        if (flat || !head.threadId || expanded !== tk) continue;
        for (const m of [...(threads[tk] ?? [])].reverse()) {
          if (emailKey(m) !== emailKey(head)) visible.push({ email: m, head: false });
        }
      }
      let idx = visible.findIndex((v) => emailKey(v.email) === selectedKey);
      // 选中的是收起的会话里的一封 (较早的、别的文件夹的): 从代表该会话的行起步, 否则会跳回列表第一行。
      if (idx < 0) {
        const sel = emails.find((m) => emailKey(m) === selectedKey) ?? selected;
        if (sel) idx = visible.findIndex((v) => v.head && threadKey(v.email) === threadKey(sel));
      }
      const cur = visible[idx];
      if (later && delta > 0 && cur?.head && expanded === threadKey(cur.email) && threads[expanded] === undefined) {
        pendingStep.current = { from: selectedKey, thread: expanded, later };
        return null;
      }
      const next = visible[idx < 0 ? 0 : idx + delta];
      if (!next) {
        keyboardInList.current = false;
        return null;
      }
      if (next.head) expandThread(next.email);
      return { email: next.email, member: !next.head };
    },
    setOpen(selectedKey, open, selected) {
      if (flat) return null;
      const members = Object.values(threads).flat();
      const sel =
        emails.find((m) => emailKey(m) === selectedKey) ??
        members.find((m) => emailKey(m) === selectedKey) ??
        selected;
      const head = sel ? rows.find((r) => threadKey(r.head) === threadKey(sel))?.head : undefined;
      if (!sel || !head || !head.threadId || (head.threadCount ?? 0) < 2) return null;
      if (open) {
        expandThread(head);
        return null;
      }
      if (expanded === threadKey(head)) {
        keyboardInList.current = !!scrollRef.current?.contains(document.activeElement);
        setExpanded("");
      }
      return emailKey(sel) === emailKey(head) ? null : head;
    },
    jump(from, kind, dir, open) {
      const root = scrollRef.current;
      if (!root) return null;
      const heads = [...root.querySelectorAll<HTMLElement>("[data-row-head]")];
      if (heads.length === 0) return null;
      // from 可能是展开区里的一封: 从它所在的会话行起跳。
      const fromRow = from ? rowOf(from)?.closest("[data-thread-row]")?.querySelector<HTMLElement>("[data-row-head]") : null;
      const i = fromRow ? heads.indexOf(fromRow) : -1;
      let j: number;
      if (kind === "edge") j = dir < 0 ? 0 : heads.length - 1;
      else if (i < 0) j = 0;
      else {
        // 翻一屏: 落在离起点一个可视高度处的那一行, 至少走一行。
        const limit = heads[i].getBoundingClientRect().top + dir * root.clientHeight;
        j = i;
        for (let k = i + dir; k >= 0 && k < heads.length; k += dir) {
          const top = heads[k].getBoundingClientRect().top;
          if (k !== i + dir && (dir > 0 ? top > limit : top < limit)) break;
          j = k;
        }
      }
      const key = heads[j]?.dataset.emailKey;
      const email = rows.find((r) => emailKey(r.head) === key)?.head ?? null;
      if (email && open) {
        keyboardInList.current = !!root.contains(document.activeElement);
        expandThread(email);
      }
      return email;
    },
    rowKeys() {
      return rows.map((r) => emailKey(r.head));
    },
    focusRow(key) {
      const row = rowOf(key);
      if (!row) return;
      if (row !== document.activeElement) row.focus({ preventScroll: true });
      row.scrollIntoView({ block: "nearest" });
    },
  }));

  // 从通讯录、通知或链接打开的邮件可能在屏幕外, 选中变化后把那一行滚进视野。
  // block: "nearest" 在行已经可见时什么都不做, 所以点击行本身不会引起跳动;
  // 记下滚过的键, 列表刷新(新邮件、标记已读)时不把用户滚回去。
  // 窄屏下打开邮件时列表是隐藏的 (正文占满屏), 隐藏时滚不了: 等列表重新显示 (返回) 再滚。
  const scrolledTo = useRef("");
  useEffect(() => {
    if (!selectedKey || scrolledTo.current === selectedKey) return;
    const row = rowOf(selectedKey);
    if (!row) return; // 还没加载到那一页, 等列表到了再滚。
    const scroll = () => {
      scrolledTo.current = selectedKey;
      row.scrollIntoView({ block: "nearest" });
    };
    if (row.getClientRects().length > 0) {
      scroll();
      return;
    }
    const observer = new ResizeObserver(() => {
      if (row.getClientRects().length === 0) return;
      observer.disconnect();
      scroll();
    });
    observer.observe(row);
    return () => observer.disconnect();
  }, [selectedKey, rowOf, threads]);

  // 上下键与 J/K 一样由 mail-shell 的全局快捷键处理 (键位可在设置里改), 行本身不再处理。
  // 点过某一行后焦点留在那一行上; 选中换到别处时焦点跟过去, 否则焦点框停在旧行上,
  // 下一次按 Enter 也会打开旧行。焦点不在列表的行上 (搜索框、阅读栏) 时不抢焦点。
  const focusedFor = useRef("");
  // 最近得到焦点的行。它被移出列表 (删除、移动、在「未读」里标为已读) 时焦点落到 body 上, 不会有事件,
  // 焦点同样要跟到新选中的行, 否则接下来的 Enter、Tab 不在列表里。
  const focusedRow = useRef<HTMLElement | null>(null);
  const onRowFocus = useCallback((e: React.FocusEvent) => {
    if (e.target instanceof HTMLElement && e.target.dataset.emailKey) focusedRow.current = e.target;
  }, []);
  useEffect(() => {
    if (!selectedKey) return;
    const active = document.activeElement;
    // 移走的也可能只是多选里有焦点的那一行, 选中没变: 焦点回到选中的行。
    const rowGone = (!active || active === document.body) && !!focusedRow.current && !focusedRow.current.isConnected;
    if (focusedFor.current === selectedKey && !rowGone) return;
    const root = scrollRef.current;
    const inList = active instanceof HTMLElement && !!active.dataset.emailKey && !!root?.contains(active);
    if (!root || (!inList && !rowGone && !keyboardInList.current)) {
      focusedFor.current = selectedKey;
      keyboardInList.current = false;
      return;
    }
    const row = rowOf(selectedKey);
    if (!row) return;
    focusedFor.current = selectedKey;
    keyboardInList.current = false;
    if (row !== active) row.focus({ preventScroll: true });
  }, [selectedKey, rowOf, threads]);

  // 触底加载。用 IntersectionObserver 而不是监听 scroll 事件：
  // scroll 在快速滚动时每帧都触发，而这里只需要知道「哨兵进入视口」这一个事实。
  // root 必须是列表自己的滚动容器: 以窗口为 root 时哨兵先被容器裁掉, rootMargin 不起作用,
  // 要真正滚到底才触发。距底部约一屏半就预加载下一页, 正常滚动碰不到加载态。
  useEffect(() => {
    const el = sentinelRef.current;
    if (!el || !hasMore || loading) return;

    const io = new IntersectionObserver(
      (entries) => {
        if (entries[0]?.isIntersecting) onLoadMore();
      },
      { root: scrollRef.current, rootMargin: "0px 0px 1200px 0px" },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [hasMore, loading, onLoadMore]);

  if (!loading && emails.length === 0) {
    if (emptyState) return <>{emptyState}</>;
    return (
      <div className="text-muted-foreground flex h-full items-center justify-center text-sm">
        {t("没有邮件")}</div>
    );
  }

  return (
    <ScrollArea ref={setScrollEl} onScroll={reportScroll} data-mail-list="" className="h-full overflow-x-hidden">
      <ul className="flex flex-col" onFocus={onRowFocus}>
        {items.map((item) => {
          if ("header" in item)
            return (
              <DateGroupHeader
                key={`group:${item.header}:${item.at}`}
                group={item.header}
                count={item.count}
                collapsed={collapsedGroups.has(item.header)}
                onToggle={() => toggleGroup(item.header)}
              />
            );
          const { head: email, unread } = item.row;
          const key = emailKey(email);
          const tk = threadKey(email);
          const count = flat ? 0 : (email.threadCount ?? 0);
          // 会话里有草稿 (多半是没写完的回复, 可能在草稿箱里) 时会话行标红, 同 Outlook; 草稿数含本行自己。
          const drafts = Math.max(flat ? 0 : (email.draftCount ?? 0), email.isDraft ? 1 : 0);
          const isOpen = !flat && !!email.threadId && expanded === tk;
          const members = isOpen ? [...(threads[tk] ?? [])].reverse() : [];
          const where = whereOf?.(email) ?? "";
          const account = accountOf?.(email) ?? null;
          const isChecked = checked?.has(key) ?? false;
          // 收件人为空的草稿退回显示发件人。
          const party = showRecipients && email.to?.length ? email.to : email.from;
          const childSelected =
            highlightSelected && members.some((m) => emailKey(m) === selectedKey && m.id !== email.id);
          // 多选时会话行左侧多一列勾选框, 成员行也要同样右移, 串联细线才能对齐头像。
          const multi = !!onCheck && (checked?.size ?? 0) > 0;
          return (
            <li key={key} data-thread-row="" className="relative">
              {/* 账号颜色 (设置 → 账户): 统一视图里一眼分出哪个邮箱的信。画在整个会话 (会话行 + 展开区) 上:
                行的绝对定位不含它自己的下边框, 画在行里会被行间分隔线截成一段一段; 同一账号的相邻会话连成一条。 */}
              {account?.color && (
                <span
                  aria-hidden
                  className="pointer-events-none absolute inset-y-0 left-0 z-10 w-0.5"
                  style={{ backgroundColor: account.color }}
                />
              )}
              {wrapRow(
                // 会话行的右键菜单按整个会话的未读判断「标记为已读 / 未读」(与行上的未读点一致)。
                unread === email.isUnread ? email : ({ ...email, isUnread: unread } as EmailSummary),
                <div
                  role="button"
                  tabIndex={0}
                  data-email-key={key}
                  data-row-head=""
                  aria-current={key === selectedKey ? "true" : undefined}
                  {...dragProps(email)}
                  onClick={(e) => {
                    const mod = e.ctrlKey || e.metaKey || e.shiftKey;
                    if (onCheck && (mod || (toggleOnClick && (checked?.size ?? 0) > 0))) {
                      onCheck(key, { shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey, row: mod });
                      return;
                    }
                    onSelect(key);
                    expandThread(email);
                  }}
                  onDoubleClick={(e) => {
                    if (!onOpen || e.ctrlKey || e.metaKey || e.shiftKey) return;
                    // 连点行里的星标、勾选框、展开会话的按钮是在操作它们, 不是要打开邮件。
                    if (onRowControl(e.target, e.currentTarget)) return;
                    onOpen(email);
                  }}
                  onKeyDown={(e) => {
                    // Ctrl+空格 (勾选焦点行)、Shift+Enter 等组合键交给 mail-shell。
                    if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onSelect(key);
                      expandThread(email);
                    }
                  }}
                  className={cn(
                    "group border-border relative flex w-full cursor-default gap-2 border-b px-3 py-2.5 text-left transition-colors",
                    "hover:bg-muted focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
                    // 多选时只有勾选的行算选中; 阅读栏里开着、却没勾选的那封淡一些, 看得出批量操作不含它。
                    ((highlightSelected && key === selectedKey && !multi) || isChecked) && SELECTED_ROW,
                    (childSelected || (highlightSelected && key === selectedKey && multi && !isChecked)) && "bg-secondary",
                    dragging.has(key) && "opacity-40",
                  )}
                >
                  {/* 未读用头像旁的色点而不是整行加粗：整行加粗在长列表里显得噪杂，
                    色点在扫视时反而更容易定位。 */}
                  {multi && (
                    <span
                      className="mt-2.5 -ml-1 shrink-0"
                      onClick={(e) => {
                        e.stopPropagation();
                        onCheck(key, { shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey, row: false });
                      }}
                    >
                      <Checkbox
                        checked={isChecked}
                        aria-label={t("选择邮件")}
                        tabIndex={-1}
                      />
                    </span>
                  )}
                  {/* 头像列撑满行高: 会话展开时, 头像下方接出串联成员的细线, 起点跟着头像走, 不依赖其它元素的高度。 */}
                  <div className="mt-0.5 flex shrink-0 flex-col items-center">
                    <div className="relative">
                      {/* 头像就是选择按钮(同 Bulwark): 鼠标移到头像上才变成对勾, 移到行的其它位置头像照常显示;
                          选中的邮件头像保持对勾, 进入多选后左侧再出现一列勾选框。 */}
                      <button
                        type="button"
                        title={onCheck ? t("选择") : undefined}
                        aria-label={t("选择邮件")}
                        aria-pressed={isChecked}
                        disabled={!onCheck}
                        onClick={(e) => {
                          e.stopPropagation();
                          onCheck?.(key, { shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey, row: false });
                        }}
                        className="group/avatar relative block size-9 rounded-full"
                      >
                        <SenderAvatar
                          email={party?.[0]?.email ?? ""}
                          name={party?.[0]?.name}
                          className="size-9"
                        />
                        {onCheck && (
                          <span
                            className={cn(
                              "bg-accent text-accent-foreground absolute inset-0 flex items-center justify-center rounded-full transition-opacity",
                              isChecked
                                ? "opacity-100"
                                : "opacity-0 group-hover/avatar:opacity-100",
                            )}
                          >
                            <Check className="size-5" strokeWidth={2.5} />
                          </span>
                        )}
                      </button>
                      {unread && (
                        <span
                          className="bg-accent ring-background absolute -top-0.5 -left-0.5 size-2.5 rounded-full ring-2"
                          aria-label={t("未读")}
                        />
                      )}
                    </div>
                    {/* 共享邮箱标记放头像下方, 不占主题行; 负外边距让它最宽可比头像多 8px 而不撑宽头像列 (串联细线按头像列定位)。 */}
                    {account?.label && (
                      <span
                        title={account.title}
                        className="text-foreground-subtle -mx-1 mt-1 max-w-11 truncate px-1 text-[10px] leading-4"
                      >
                        {account.label}
                      </span>
                    )}
                    {/* 不能靠 items-center 居中: 36px 列里 1px 线落在 17.5px, 与下方成员行的 30px 细线错开半像素, 看着是歪的。 */}
                    {isOpen && members.length > 0 && (
                      <span aria-hidden className="bg-muted-foreground/30 -mb-2.5 ml-[18px] w-px flex-1 self-start" />
                    )}
                  </div>

                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span
                        className={cn(
                          "min-w-0 flex-1 truncate text-sm",
                          unread && "font-medium",
                        )}
                      >
                        {showRecipients && email.to?.length
                          ? t("致：{0}", displayAddressList(email.to))
                          : displayAddressList(email.from) || t("(无发件人)")}
                      </span>
                      {count > 1 && (
                        <button
                          type="button"
                          aria-label={
                            isOpen ? t("收起会话") : t("展开会话，共 {0} 封", count)
                          }
                          aria-expanded={isOpen}
                          title={
                            isOpen ? t("收起会话") : t("展开会话（共 {0} 封）", count)
                          }
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleThread(email);
                          }}
                          className={cn(
                            "flex h-4 shrink-0 items-center rounded-full px-1.5 text-[11px] leading-none tabular-nums transition-colors",
                            isOpen
                              ? "bg-accent/15 text-accent-strong"
                              : "bg-muted text-muted-foreground hover:text-foreground",
                          )}
                        >
                          {count}
                        </button>
                      )}
                      {email.hasAttachment && (
                        <Paperclip className="text-muted-foreground size-3.5 shrink-0" aria-label={t("附件")} />
                      )}
                      {/* 签名标记与回形针一起放在日期旁, 同 Outlook; 无效的签名标红。多封的会话行不标:
                          行代表整个会话, 签名只属于其中的某几封 (常常只有自己发的), 展开后在各封上标出。 */}
                      {email.signed && count < 2 && <SignatureMark email={email} className="size-3.5" />}
                      <span className="text-foreground-subtle shrink-0 text-xs tabular-nums">
                        {listDate(email.receivedAt)}
                      </span>
                    </div>

                    <div className="mt-0.5 flex items-center gap-1.5">
                      <span
                        className={cn(
                          "min-w-0 flex-1 truncate text-sm",
                          unread ? "text-foreground" : "text-muted-foreground",
                        )}
                      >
                        {drafts > 0 && (
                          <span className="text-destructive-strong">
                            {drafts > 1 ? t("[草稿：{0}]", drafts) : t("[草稿]")}{" "}
                          </span>
                        )}
                        {email.subject || t("(无主题)")}
                      </span>
                      {where && (
                        <span
                          className="bg-secondary text-muted-foreground max-w-32 shrink-0 truncate rounded-sm px-1.5 text-xs"
                          title={where}
                        >
                          {where}
                        </span>
                      )}
                      {email.isPinned && (
                        <Pin className="text-accent size-3.5 shrink-0" aria-label={t("已固定")} />
                      )}
                      {onDelete && (
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onDelete(email);
                          }}
                          aria-label={t("删除")}
                          title={t("删除")}
                          className="hover:bg-muted text-muted-foreground hover:text-destructive shrink-0 rounded-sm p-0.5 opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
                        >
                          <Trash2 className="size-3.5" />
                        </button>
                      )}
                      <FlagButton email={email} idleClass="opacity-0 group-hover:opacity-100" onToggleFlag={onToggleFlag} />
                    </div>

                    {/* 标签放在摘要行右侧 (同 Outlook 的类别), 不挤主题; 最多两个, 其余收成 +N。会话行只看代表的这封。 */}
                    <div className="mt-0.5 flex min-w-0 items-center gap-1.5">
                      <p className="text-muted-foreground min-w-0 flex-1 truncate text-xs">{email.preview}</p>
                      <TagChips labels={email.labels} max={2} className="max-w-[60%] shrink-0" />
                    </div>

                    {/* 验证码与附件名单独一行, 只在有的时候出现; 一行放不下时附件名先缩, 不换行。 */}
                    {(email.code || (email.attachmentNames?.length ?? 0) > 0) && (
                      <div className="mt-1.5 flex min-w-0 items-center gap-1.5 overflow-hidden">
                        {email.code && <OtpChip code={email.code} />}
                        {email.attachmentNames && email.attachmentNames.length > 0 && (
                          <AttachmentChips
                            names={email.attachmentNames}
                            onDragOut={(i) => dragListedAttachmentOut(email.accountId, email.id, email.attachmentNames ?? [], i)}
                          />
                        )}
                      </div>
                    )}
                  </div>
                </div>,
              )}
              {isOpen && (
                <ul className="border-border bg-secondary/40 border-b">
                  {members.length === 0 && (
                    <li className="text-muted-foreground px-12 py-2 text-xs">
                      {t("载入中…")}</li>
                  )}
                  {members.map((m, i) => (
                    <Fragment key={emailKey(m)}>
                      <li className="relative">
                        <ThreadRail
                          first={i === 0}
                          last={i === members.length - 1}
                          inset={multi}
                        />
                        {/* 与会话行一样可以右键、加星标、删除; 行里有按钮, 所以外层不能是 button。 */}
                        {wrapRow(
                          m,
                          <div
                            role="button"
                            tabIndex={0}
                            data-email-key={emailKey(m)}
                            {...dragProps(m, true)}
                            onClick={() => onSelect(emailKey(m), m)}
                            onDoubleClick={(e) => {
                              if (!onRowControl(e.target, e.currentTarget)) onOpen?.(m);
                            }}
                            onKeyDown={(e) => {
                              if (e.target !== e.currentTarget) return;
                              if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
                              if (e.key === "Enter" || e.key === " ") {
                                e.preventDefault();
                                onSelect(emailKey(m), m);
                              }
                            }}
                            aria-current={
                              emailKey(m) === selectedKey ? "true" : undefined
                            }
                            className={cn(
                              "group/member flex w-full cursor-default items-center gap-2 py-1.5 pr-3 text-left text-sm",
                              multi ? "pl-[68px]" : "pl-12",
                              "focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
                              highlightSelected && emailKey(m) === selectedKey
                                ? SELECTED_ROW
                                : "hover:bg-muted",
                              dragging.has(emailKey(m)) && "opacity-40",
                            )}
                          >
                            {/* 未读与会话行一样在头像角上标色点, 名字加粗、摘要用正文色; 只靠字重在小字里看不出来。 */}
                            <span className="relative shrink-0">
                              <SenderAvatar
                                email={m.from?.[0]?.email ?? ""}
                                name={m.from?.[0]?.name}
                                className="size-5 text-[9px]"
                              />
                              {m.isUnread && (
                                <span
                                  className="bg-accent ring-background absolute -top-0.5 -left-0.5 size-2 rounded-full ring-2"
                                  aria-label={t("未读")}
                                />
                              )}
                            </span>
                            <span
                              className={cn(
                                "w-24 shrink-0 truncate",
                                m.isUnread && "font-semibold",
                              )}
                            >
                              {m.from?.[0]?.name ||
                                m.from?.[0]?.email ||
                                t("(无发件人)")}
                            </span>
                            <span
                              className={cn(
                                "min-w-0 flex-1 truncate text-xs",
                                m.isUnread ? "text-foreground" : "text-muted-foreground",
                              )}
                            >
                              {m.isDraft && <span className="text-destructive-strong">{t("[草稿]")} </span>}
                              {m.preview}
                            </span>
                            {m.hasAttachment && (
                              <Paperclip className="text-muted-foreground size-3 shrink-0" />
                            )}
                            {m.signed && <SignatureMark email={m} className="size-3" />}
                            <TagDots labels={m.labels} />
                            {onDelete && (
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  onDelete(m, true);
                                }}
                                aria-label={t("删除")}
                                title={t("删除")}
                                className="hover:bg-muted text-muted-foreground hover:text-destructive shrink-0 rounded-sm p-0.5 opacity-0 group-hover/member:opacity-100 focus-visible:opacity-100"
                              >
                                <Trash2 className="size-3.5" />
                              </button>
                            )}
                            <FlagButton email={m} idleClass="opacity-0 group-hover/member:opacity-100" onToggleFlag={onToggleFlag} />
                            <span className="text-foreground-subtle shrink-0 text-xs tabular-nums">
                              {listDate(m.receivedAt)}
                            </span>
                          </div>,
                          true,
                        )}
                      </li>
                    </Fragment>
                  ))}
                </ul>
              )}
            </li>
          );
        })}
      </ul>

      {loading && (
        <div className="flex flex-col gap-3 p-3">
          {[0, 1, 2].map((i) => (
            <div key={i} className="flex flex-col gap-1.5">
              <Skeleton className="h-3.5 w-1/3" />
              <Skeleton className="h-3.5 w-2/3" />
            </div>
          ))}
        </div>
      )}

      <div ref={sentinelRef} className="h-1" />
    </ScrollArea>
  );
}

/** 事件落在行里的按钮、勾选框这类控件上 (行本身也可能是 button, 不算)。 */
function onRowControl(target: EventTarget, row: Element): boolean {
  const control = target instanceof Element ? target.closest("button, a, input, [role=checkbox], [role=button]") : null;
  return !!control && control !== row && row.contains(control);
}

/**
 * 列表里的一项: 日期组的标题 (count: 组里的行数, at: 组里第一行在全部行里的位置) 或一行。
 * at 只用来区分标题: 列表不是严格按时间排的时候 (服务器搜索结果接在本地结果后面), 同一个组会出现两段。
 */
type ListItem = { header: DateGroupKey; count: number; at: number } | { row: ThreadRow };

/** 日期组的名字; 本周早些的各天用当前语言的星期几。 */
function dateGroupLabel(group: DateGroupKey): string {
  if (group.startsWith("weekday:")) {
    const day = Number(group.slice("weekday:".length));
    // 2023-01-01 是星期日: 加 day 天就是对应的星期几。
    const name = new Intl.DateTimeFormat(dateLocale(), { weekday: "long" }).format(new Date(2023, 0, 1 + day));
    return name.charAt(0).toLocaleUpperCase(dateLocale()) + name.slice(1);
  }
  switch (group) {
    case "pinned":
      return t("已固定");
    case "future":
      return t("将来");
    case "today":
      return t("今天");
    case "yesterday":
      return t("昨天");
    case "lastWeek":
      return t("上周");
    case "twoWeeksAgo":
      return t("两周前");
    case "threeWeeksAgo":
      return t("三周前");
    case "earlierThisMonth":
      return t("本月早些时候");
    case "lastMonth":
      return t("上月");
    default:
      return t("更早");
  }
}

/** 日期组的标题行: 点一下收起 / 展开, 滚动时贴在列表顶部, 同 Outlook。 */
function DateGroupHeader({
  group,
  count,
  collapsed,
  onToggle,
}: {
  group: DateGroupKey;
  count: number;
  collapsed: boolean;
  onToggle: () => void;
}) {
  const label = dateGroupLabel(group);
  return (
    // 两层底色: --muted 在亮色主题下是半透明的, 单用它吸顶时下面滚过的邮件行会透出来。
    <li className="bg-background sticky top-0 z-10 border-b">
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={!collapsed}
        title={collapsed ? t("展开 {0}", label) : t("收起 {0}", label)}
        className="bg-muted text-muted-foreground hover:text-foreground flex h-7 w-full items-center gap-1.5 px-3 text-left text-xs font-semibold"
      >
        <ChevronRight className={cn("size-3.5 shrink-0 transition-transform", !collapsed && "rotate-90")} />
        <span className="min-w-0 flex-1 truncate">{label}</span>
        {collapsed && <span className="font-normal tabular-nums">{count}</span>}
      </button>
    </li>
  );
}

/**
 * 展开会话里串起成员行的细线, 接着会话行头像下方那段往下走, 最后一封只画到行中点。
 * 水平位置对准会话行头像中心: 行左内边距 12px + 半个头像 18px = 30px;
 * 多选时会话行多出勾选框列 (16px 宽、-4px 外边距、8px 间距), 整体右移 20px, 成员行跟着右移。
 * 首行往上多画 5px, 盖住成员区 4px 上内边距和会话行 1px 底边框。
 * 选中的成员在线上盖一段 3px 强调色竖条。
 */
function ThreadRail({
  first,
  last,
  inset,
}: {
  first: boolean;
  last: boolean;
  inset: boolean;
}) {
  return (
    <>
      <span
        aria-hidden
        className={cn(
          "bg-muted-foreground/30 pointer-events-none absolute w-px",
          inset ? "left-[50px]" : "left-[30px]",
          // 第一封接到会话行头像下的细线: 越过会话行的下边框。
          first ? "-top-px" : "top-0",
          last ? "bottom-1/2" : "bottom-0",
        )}
      />
    </>
  );
}
