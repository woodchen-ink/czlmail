"use client";

import { t, tContext } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useRef, useState } from "react";
import {
  AppWindow,
  ChevronLeft,
  ChevronRight,
  Bell,
  BookOpen,
  BookUser,
  CalendarClock,
  CalendarDays,
  Download,
  ExternalLink,
  FileText,
  Folder,
  Code2,
  IdCard,
  Info,
  Keyboard,
  FolderSearch,
  ListFilter,
  Loader2,
  MessageSquare,
  Palette,
  PenLine,
  Plane,
  Plus,
  RefreshCw,
  ScrollText,
  Search,
  ShieldCheck,
  Sparkles,
  Tag,
  Trash2,
  Upload,
  UserRound,
  X,
} from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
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
import { cn } from "@/lib/utils";
import { SELECTED_NAV } from "@/lib/selection";
import { canSelfUpdate, isNative, nativePlatform } from "@/lib/native-bridge";
import { useCompact } from "@/lib/use-compact";
import { useEdgeSwipe } from "@/lib/use-edge-swipe";
import { fileSize } from "@/lib/format";
import {
  Events,
  api,
  errorMessage,
  onEvent,
  type Account,
  type Template,
  type UpdateInfo,
} from "@/lib/api";
import { forgetCachedEmails } from "@/lib/email-cache";
import { anyAccountSupports, primaryPersonal, useAccounts as useAllAccounts, usePrimarySupports, type Feature } from "@/lib/account-features";
import { BrowserOpenURL } from "@/wailsjs/runtime/runtime";
import { NotesSection } from "@/components/settings/notes-section";
import { AISection } from "@/components/settings/ai-section";
import { FiltersSection } from "@/components/settings/filters-section";
import { ShortcutsSection } from "@/components/settings/shortcuts-section";
import { TagsSection } from "@/components/settings/tags-section";
import { SmartFoldersSection } from "@/components/settings/smart-folders-section";
import {
  AppearanceSection,
  ComposeSection,
  IntegrationSection,
  NotificationsSection,
  ReadingSection,
} from "@/components/settings/general-sections";
import { FoldersSection, IdentitiesSection, ScheduledSection, VacationSection } from "@/components/settings/mail-sections";
import { AddressBooksSection, CalendarsSection } from "@/components/settings/pim-sections";
import { Card, Divider, Row, SectionTitle, useSettings } from "@/components/settings/ui";
import { SignInsCard } from "@/components/settings/sign-ins-section";
import { MailboxesCard } from "@/components/settings/mailboxes-card";
import { searchSettings, type SettingsHit } from "@/components/settings/search-index";
import { store } from "@/wailsjs/go/models";
import { listen } from "@/lib/app-bus";
import { clearSessionCaches } from "@/lib/session-caches";

export type Section =
  | "account"
  | "appearance"
  | "notifications"
  | "integration"
  | "reading"
  | "compose"
  | "shortcuts"
  | "notes"
  | "ai"
  | "identities"
  | "vacation"
  | "filters"
  | "templates"
  | "folders"
  | "tags"
  | "smartFolders"
  | "scheduled"
  | "privacy"
  | "calendars"
  | "addressbooks"
  | "about";

/** 移动端壳里没有的能力: 开机自启与默认应用登记 (iOS 由系统设置管), 以及键盘快捷键。 */
const DESKTOP_ONLY: Section[] = ["integration", "shortcuts"];

/** 依赖服务器能力的设置: 没有任何账号支持时不显示, 部分支持时分区内只列支持的账号。 */
const SECTION_FEATURE: Partial<Record<Section, Feature | "scheduled">> = {
  identities: "submission",
  scheduled: "scheduled",
  vacation: "vacation",
  filters: "sieve",
  calendars: "calendars",
  addressbooks: "contacts",
};

const getGroups = (accounts: Account[] | null): { title: string; items: { id: Section; label: string; icon: typeof Palette }[] }[] => {
  const native = isNative();
  const shown = (id: Section) => (!native || !DESKTOP_ONLY.includes(id)) && (!SECTION_FEATURE[id] || anyAccountSupports(accounts, SECTION_FEATURE[id]));
  return allGroups()
    .map((g) => ({ ...g, items: g.items.filter((i) => shown(i.id)) }))
    .filter((g) => g.items.length > 0);
};

const allGroups: () => ({ title: string; items: { id: Section; label: string; icon: typeof Palette }[] }[]) = () => ([
  {
    title: t("通用"),
    items: [
      { id: "account", label: t("账户"), icon: UserRound },
      { id: "appearance", label: t("外观"), icon: Palette },
      { id: "notifications", label: t("通知"), icon: Bell },
      { id: "integration", label: t("默认应用与启动"), icon: AppWindow },
      { id: "reading", label: t("阅读"), icon: BookOpen },
      { id: "compose", label: t("写信"), icon: PenLine },
      { id: "shortcuts", label: t("键盘快捷键"), icon: Keyboard },
      { id: "notes", label: t("笔记"), icon: FileText },
      { id: "ai", label: t("AI 助手"), icon: Sparkles },
    ],
  },
  {
    title: t("邮件"),
    items: [
      { id: "identities", label: t("发件身份与签名"), icon: IdCard },
      { id: "vacation", label: t("自动回复"), icon: Plane },
      { id: "filters", label: t("过滤规则"), icon: ListFilter },
      { id: "templates", label: t("邮件模板"), icon: FileText },
      { id: "folders", label: tContext("heading", "文件夹"), icon: Folder },
      { id: "tags", label: t("标签"), icon: Tag },
      { id: "smartFolders", label: t("筛选文件夹"), icon: FolderSearch },
      { id: "scheduled", label: tContext("heading", "定时发送"), icon: CalendarClock },
      { id: "privacy", label: t("内容与发件人"), icon: ShieldCheck },
    ],
  },
  {
    title: t("日历与通讯录"),
    items: [
      { id: "calendars", label: t("日历"), icon: CalendarDays },
      { id: "addressbooks", label: t("通讯录"), icon: BookUser },
    ],
  },
  {
    title: t("其它"),
    items: [{ id: "about", label: t("关于与更新"), icon: Info }],
  },
]);

/** 搜索跳到某一行后短暂描出它的边框。 */
const FOUND_FLASH = ["rounded-sm", "outline-2", "outline-offset-4", "outline-primary/60"];

export const GITHUB_URL = "https://github.com/woodchen-ink/czlmail";
export const FORUM_URL = "https://sunai.net/t/topic/1485";
// 版本说明写在带注释的 tag 里, CI 发布时作为 Release 正文, 见 CLAUDE.md「版本」。
export const CHANGELOG_URL = `${GITHUB_URL}/releases`;

export function SettingsShell({ active, onSignedOut }: { active: boolean; onSignedOut: () => void }) {
  useI18n();
  const [section, setSectionState] = useState<Section>("account");
  const [hasUpdate, setHasUpdate] = useState(false);
  // 窄屏下先列分组, 点进去才显示具体设置。
  const compact = useCompact();
  const [mobileOpen, setMobileOpen] = useState(false);
  const setSection = useCallback((s: Section) => {
    setSectionState(s);
    setMobileOpen(true);
  }, []);
  const allAccounts = useAllAccounts();
  const groups = getGroups(allAccounts);
  // 所在分区因账号能力变化被藏掉时 (例如移除了唯一有日历的登录), 内容区退回「账户」。
  const visible = groups.some((g) => g.items.some((i) => i.id === section));
  const current: Section = visible ? section : "account";

  useEffect(() => {
    const off = listen("openSettings", ({ section: s }) => setSection(s as Section));
    const offUpd = onEvent(Events.updateAvailable, () => setHasUpdate(true));
    api
      .getPendingUpdate()
      .then((info) => setHasUpdate(!!info?.available))
      .catch(() => {});
    return () => {
      off();
      offUpd();
    };
  }, [setSection]);
  const on = (id: Section) => active && current === id;
  const swipeBack = useEdgeSwipe(compact && mobileOpen ? () => setMobileOpen(false) : null);
  const showNav = !compact || !mobileOpen;
  const showContent = !compact || mobileOpen;

  // 搜索: 有输入时侧栏换成结果列表, 选中一项就切到它的分区并把那一行滚到眼前、闪一下边框。
  const [query, setQuery] = useState("");
  const [picked, setPicked] = useState(0);
  const [target, setTarget] = useState<{ anchor: string } | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const labels = new Map(groups.flatMap((g) => g.items.map((i) => [i.id, i.label] as const)));
  // 索引只有一百来项, 每次输入重新匹配即可, 换界面语言时结果也跟着变。
  const hits = query.trim() ? searchSettings(query, new Set(labels.keys()), isNative(), nativePlatform() === "android") : null;
  const openHit = (hit: SettingsHit) => {
    setSection(hit.section);
    // 再选同一项也要重新定位, 所以每次换一个新对象。
    setTarget({ anchor: hit.anchor });
  };

  useEffect(() => {
    if (!target) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let recheck: ReturnType<typeof setTimeout> | undefined;
    let flashed: HTMLElement | null = null;
    let tries = 0;
    const find = () => {
      const root = contentRef.current;
      const el = root
        ? [...root.querySelectorAll<HTMLElement>("h2, p, label, button, span")].find((n) => n.textContent?.trim() === target.anchor)
        : undefined;
      // 分区的内容常常要等数据载入才出现, 最多等 2 秒; 找不到时停在分区顶部。
      if (!el) {
        if (tries++ < 20) timer = setTimeout(find, 100);
        return;
      }
      flashed = el.closest<HTMLElement>("[data-settings-item]") ?? (el.tagName === "LABEL" ? el.parentElement : el);
      if (!flashed) return;
      flashed.scrollIntoView({ block: "center", behavior: "smooth" });
      flashed.classList.add(...FOUND_FLASH);
      const box = flashed;
      // 分区里别的数据载入后行会往下挪 (例如「账户」里的登录列表), 挪出视野时再滚一次。
      recheck = setTimeout(() => {
        const view = root?.getBoundingClientRect();
        const rect = box.getBoundingClientRect();
        if (view && (rect.top < view.top || rect.bottom > view.bottom)) box.scrollIntoView({ block: "center" });
      }, 600);
      timer = setTimeout(() => box.classList.remove(...FOUND_FLASH), 1800);
    };
    find();
    return () => {
      clearTimeout(timer);
      clearTimeout(recheck);
      flashed?.classList.remove(...FOUND_FLASH);
    };
  }, [target]);

  // 用上下键选到列表外的结果时, 把它滚到眼前。
  useEffect(() => {
    if (!query) return;
    document.querySelector("#settings-search-results [data-picked]")?.scrollIntoView({ block: "nearest" });
  }, [picked, query]);

  // Ctrl+F (macOS ⌘F) 在设置页里聚焦搜索框。
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.key.toLowerCase() !== "f") return;
      // 弹窗、菜单开着时不抢: 搜索框在它们后面, 聚焦不了, 窄屏下还会把后面的页面退回导航。
      if (document.querySelector("[role=dialog], [role=alertdialog], [role=menu]")) return;
      e.preventDefault();
      setMobileOpen(false);
      requestAnimationFrame(() => {
        searchRef.current?.focus();
        searchRef.current?.select();
      });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active]);

  const navItem = (selected: boolean) =>
    cn(
      "flex items-center gap-2 rounded-sm px-2 py-1.5 text-left text-sm transition-colors",
      "hover:bg-muted focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
      selected && cn(SELECTED_NAV, "font-medium"),
    );

  return (
    <div className="flex h-full">
      <nav
        className={cn(
          "czl-scroll flex shrink-0 flex-col gap-0.5 overflow-y-auto p-2",
          // 手机上的分组列表: 页面底色衬出卡片底的分组 (暗色下 sidebar 与 card 同色)。
          compact ? "bg-background w-full" : "bg-sidebar border-border w-56 border-r",
          !showNav && "hidden",
        )}
        aria-label={t("设置")}
      >
        {/* 手机上是 iOS 的大标题。 */}
        <h1 className={cn("px-2 font-semibold", compact ? "pt-2 pb-3 text-3xl font-bold" : "py-2 text-base")}>{t("设置")}</h1>
        <div className="relative mb-2 px-0.5">
          <Search className="text-muted-foreground pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2" />
          <Input
            ref={searchRef}
            type="search"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setPicked(0);
            }}
            onKeyDown={(e) => {
              // 输入法合成中的 Enter (上屏)、上下键 (选候选字) 是给输入法的。
              if (e.nativeEvent.isComposing) return;
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                if (!hits?.length) return;
                e.preventDefault();
                setPicked((p) => (e.key === "ArrowDown" ? Math.min(p + 1, hits.length - 1) : Math.max(p - 1, 0)));
              } else if (e.key === "Enter") {
                const hit = hits?.[picked];
                if (hit) openHit(hit);
              } else if (e.key === "Escape" && query) {
                e.preventDefault();
                e.stopPropagation();
                setQuery("");
              }
            }}
            placeholder={t("搜索设置")}
            aria-label={t("搜索设置")}
            aria-controls="settings-search-results"
            className="h-8 pr-8 pl-8 [&::-webkit-search-cancel-button]:hidden"
          />
          {query && (
            <button
              type="button"
              onClick={() => {
                setQuery("");
                searchRef.current?.focus();
              }}
              aria-label={t("清除搜索")}
              className="text-muted-foreground hover:text-foreground absolute top-1/2 right-2.5 -translate-y-1/2"
            >
              <X className="size-3.5" />
            </button>
          )}
        </div>
        {hits && (
          <div id="settings-search-results" className="flex flex-col gap-0.5">
            {hits.length === 0 && <p className="text-muted-foreground px-2 py-4 text-center text-sm">{t("没有找到相关设置，换个说法试试")}</p>}
            {hits.map((hit, i) => (
              <button
                key={hit.key}
                type="button"
                onClick={() => {
                  setPicked(i);
                  openHit(hit);
                }}
                data-picked={i === picked || undefined}
                className={cn(navItem(i === picked), "flex-col items-stretch gap-0")}
              >
                <span className="[overflow-wrap:anywhere]">{hit.title}</span>
                {/* 命中的就是分区标题时不重复写分区名。 */}
                {labels.get(hit.section) !== hit.title && (
                  <span className="text-muted-foreground truncate text-xs font-normal">{labels.get(hit.section)}</span>
                )}
                {hit.desc && <span className="text-muted-foreground line-clamp-2 text-xs font-normal">{hit.desc}</span>}
              </button>
            ))}
          </div>
        )}
        {/* 手机上是分组列表 (iOS inset grouped): 每组一块圆角底, 行间细分隔线; 一次只看一类, 不标当前项。 */}
        {!hits && groups.map((g) => (
          <div key={g.title} className={cn("mb-2 flex flex-col", compact ? "mb-5" : "gap-0.5")}>
            <p className={cn("text-muted-foreground px-2 pt-1 pb-0.5 text-xs", compact && "px-3 pb-1.5 uppercase")}>{g.title}</p>
            <div className={cn("flex flex-col", compact ? "bg-card divide-border divide-y overflow-hidden rounded-xl" : "gap-0.5")}>
            {g.items.map((s) => (
              <button
                key={s.id}
                type="button"
                onClick={() => setSection(s.id)}
                className={compact ? "flex min-h-11 items-center gap-3 px-3 text-left text-[15px] active:bg-muted focus-visible:outline-none" : navItem(current === s.id)}
              >
                <s.icon className="text-muted-foreground size-4" />
                {s.label}
                {s.id === "about" && hasUpdate && (
                  <span className="bg-destructive text-primary-foreground ml-auto rounded-sm px-1.5 text-[10px] leading-4">{t("新版本")}</span>
                )}
                {compact && <ChevronRight className="text-muted-foreground ml-auto size-4" />}
              </button>
            ))}
            </div>
          </div>
        ))}
      </nav>

      <div ref={swipeBack} className={cn("bg-background flex min-w-0 flex-1 flex-col", !showContent && "hidden")}>
        {/* 宽屏没有顶行: Windows 上留出右上角窗口按钮的高度, 也是拖动窗口的地方 (components/window-controls.tsx)。 */}
        {!compact && <div className="titlebar hidden h-10 shrink-0 [.win_&]:block" />}
        {compact && (
          <div className="titlebar border-border relative flex h-11 shrink-0 items-center gap-1 border-b px-1">
            <Button variant="ghost" size="sm" onClick={() => setMobileOpen(false)} className="text-brand-strong z-10 gap-0 px-1 text-[15px]">
              <ChevronLeft className="size-6" />
              {t("设置")}
            </Button>
            {/* iOS 导航栏: 返回 + 上一级名在左, 当前页标题居中。 */}
            <span className="pointer-events-none absolute inset-x-24 truncate text-center text-[15px] font-semibold">{labels.get(current)}</span>
          </div>
        )}
      <div ref={contentRef} className="czl-scroll min-w-0 flex-1 overflow-y-auto">
        <div className={cn("mx-auto flex max-w-3xl flex-col gap-6", compact ? "p-4" : "p-8")}>
          {current === "account" && <AccountSection active={on("account")} onSignedOut={onSignedOut} />}
          {current === "appearance" && <AppearanceSection active={on("appearance")} />}
          {current === "notifications" && <NotificationsSection active={on("notifications")} />}
          {current === "integration" && <IntegrationSection active={on("integration")} />}
          {current === "reading" && <ReadingSection active={on("reading")} />}
          {current === "compose" && <ComposeSection active={on("compose")} />}
          {current === "shortcuts" && <ShortcutsSection active={on("shortcuts")} />}
          {current === "notes" && <NotesSection active={on("notes")} />}
          {current === "ai" && <AISection active={on("ai")} />}
          {current === "identities" && <IdentitiesSection active={on("identities")} />}
          {current === "vacation" && <VacationSection active={on("vacation")} />}
          {current === "filters" && <FiltersSection active={on("filters")} />}
          {current === "templates" && <TemplateSection active={on("templates")} />}
          {current === "folders" && <FoldersSection active={on("folders")} />}
          {current === "tags" && <TagsSection active={on("tags")} />}
          {current === "smartFolders" && <SmartFoldersSection active={on("smartFolders")} />}
          {current === "scheduled" && <ScheduledSection active={on("scheduled")} />}
          {current === "privacy" && <PrivacySection active={on("privacy")} />}
          {current === "calendars" && <CalendarsSection active={on("calendars")} />}
          {current === "addressbooks" && <AddressBooksSection active={on("addressbooks")} />}
          {current === "about" && <AboutSection active={on("about")} />}
        </div>
      </div>
      </div>
    </div>
  );
}

/* ---------------- 隐私 ---------------- */

function PrivacySection({ active }: { active: boolean }) {
  useI18n();
  const { settings, save } = useSettings(active);
  const [accountId, setAccountId] = useState("");
  const [senders, setSenders] = useState<string[]>([]);
  const [adding, setAdding] = useState("");
  const [filter, setFilter] = useState("");
  const trustSynced = usePrimarySupports("contacts");

  const load = useCallback(async () => {
    try {
      const accounts = (await api.listAccounts()) ?? [];
      // 信任名单只跟主登录走 (后端 personalAccountID), 账号排过先后时第一个个人账号不一定是它。
      const personal = primaryPersonal(accounts) ?? accounts[0];
      if (!personal) return;
      setAccountId(personal.id);
      setSenders((await api.listTrustedSenders(personal.id)) ?? []);
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }, []);

  useEffect(() => {
    if (active) load();
  }, [active, load]);

  async function add() {
    const addr = adding.trim().toLowerCase();
    if (!/^[^@\s]+@[^@\s]+$/.test(addr)) {
      toast.error(t("请输入完整的邮箱地址"));
      return;
    }
    try {
      await api.trustSender(accountId, addr);
      forgetCachedEmails();
      setAdding("");
      setSenders((s) => [...new Set([...s, addr])].sort());
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  async function remove(addr: string) {
    try {
      await api.untrustSender(accountId, addr);
      forgetCachedEmails();
      setSenders((s) => s.filter((x) => x !== addr));
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  const shown = senders.filter((s) => s.includes(filter.trim().toLowerCase()));

  return (
    <>
      <SectionTitle title={t("隐私与安全")} desc={t("远程图片默认全部拦截：加载图片会让发件人知道你何时、在哪打开了邮件。")} />
      <Card>
        <Row title={t("信任通讯录里的联系人")} desc={t("来自通讯录联系人的邮件自动加载图片")}>
          <Switch
            checked={!!settings?.trustAddressBookSenders}
            disabled={!settings}
            onCheckedChange={(on) => save({ trustAddressBookSenders: on })}
          />
        </Row>
      </Card>

      <SectionTitle
        title={t("信任的发件人")}
        desc={
          trustSynced
            ? t("这些地址的邮件会直接加载图片。名单保存在服务器的「Trusted Senders」通讯录里，与 Bulwark 网页端及其它设备共用。")
            : t("这些地址的邮件会直接加载图片。主登录的服务器没有通讯录，名单只保存在本机。")
        }
        small
      />
      <Card>
        <div className="flex gap-2">
          <Input
            value={adding}
            onChange={(e) => setAdding(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && add()}
            placeholder={t("添加邮箱地址")}
          />
          <Button onClick={add} disabled={!adding.trim()}>
            <Plus className="size-4" />
            {t("添加")}</Button>
        </div>
        {senders.length > 8 && <Input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder={t("在 {0} 个地址中筛选", senders.length)} />}
        {shown.length === 0 ? (
          <p className="text-muted-foreground py-4 text-center text-sm">{senders.length ? t("没有匹配的地址") : t("还没有信任的发件人。打开邮件时选择「始终信任此发件人」，就会记在这里。")}</p>
        ) : (
          <ul className="border-border max-h-96 overflow-y-auto rounded-md border">
            {shown.map((addr, i) => (
              <li key={addr} className={cn("flex items-center gap-2 px-3 py-1.5 text-sm", i > 0 && "border-border border-t")}>
                <span className="min-w-0 flex-1 truncate">{addr}</span>
                <Button variant="ghost" size="icon" className="size-7" aria-label={t("移除 {0}", addr)} onClick={() => remove(addr)}>
                  <X className="size-4" />
                </Button>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </>
  );
}

/* ---------------- 模板 ---------------- */

const getBuiltinPlaceholders = () => ([
  { name: "date", label: t("今天日期") },
  { name: "day_of_week", label: t("星期") },
  { name: "sender_name", label: t("你的名字") },
  { name: "recipient_name", label: t("收件人名字") },
]);

function TemplateSection({ active }: { active: boolean }) {
  useI18n();
  const [templates, setTemplates] = useState<Template[]>([]);
  const [editing, setEditing] = useState<Template | null>(null);
  const [deleting, setDeleting] = useState<Template | null>(null);
  const synced = usePrimarySupports("files");

  const load = useCallback(async () => {
    try {
      setTemplates((await api.listTemplates()) ?? []);
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }, []);

  useEffect(() => {
    if (active) load();
  }, [active, load]);

  useEffect(() => onEvent(Events.templatesChanged, load), [load]);

  async function importFile() {
    try {
      const n = await api.importTemplatesFile();
      if (n > 0) {
        toast.success(t("已导入 {0} 个模板", n));
        load();
      }
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  async function remove(t: Template) {
    try {
      await api.deleteTemplate(t.id);
      load();
    } catch (err) {
      toast.error(errorMessage(err));
    }
  }

  return (
    <>
      <div className="flex items-end justify-between gap-4">
        <SectionTitle
          title={t("邮件模板")}
          desc={
            synced
              ? t("写信时从模板开始，可以使用 {{占位符}}。模板保存在网盘的「CZL Mail」文件夹里，自动同步到你的其它设备。")
              : t("写信时从模板开始，可以使用 {{占位符}}。主登录的服务器没有文件存储，模板只保存在本机。")
          }
        />
        <div className="flex shrink-0 gap-2">
          <Button variant="outline" size="sm" onClick={importFile} title={t("支持本程序与 Bulwark 导出的模板文件")}>
            <Upload className="size-4" />
            {t("导入")}</Button>
          <Button size="sm" onClick={() => setEditing(store.Template.createFrom({ id: "", name: "", category: "", subject: "", body: "" }))}>
            <Plus className="size-4" />
            {t("新建模板")}</Button>
        </div>
      </div>

      {templates.length === 0 ? (
        <Card>
          <p className="text-muted-foreground py-6 text-center text-sm">{t("还没有模板。常用的内容存成模板后，写信时可以直接插入。")}</p>
        </Card>
      ) : (
        <Card className="gap-0 p-0">
          {templates.map((template, i) => (
            <div key={template.id} className={cn("flex items-center gap-3 px-4 py-3", i > 0 && "border-border border-t")}>
              <FileText className="text-muted-foreground size-4 shrink-0" />
              <div className="min-w-0 flex-1">
                <p className="truncate text-sm font-medium">
                  {template.name}
                  {template.category && <span className="text-muted-foreground ml-2 text-xs font-normal">{template.category}</span>}
                </p>
                <p className="text-muted-foreground truncate text-xs">{template.subject || template.body.slice(0, 80)}</p>
              </div>
              <Button variant="ghost" size="sm" onClick={() => setEditing(template)}>
                {t("编辑")}</Button>
              <Button variant="ghost" size="icon" className="size-8" aria-label={t("删除")} onClick={() => setDeleting(template)}>
                <Trash2 className="size-4" />
              </Button>
            </div>
          ))}
        </Card>
      )}

      <TemplateDialog template={editing} onClose={() => setEditing(null)} onSaved={load} />

      <AlertDialog open={deleting !== null} onOpenChange={(o) => !o && setDeleting(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("删除模板")}</AlertDialogTitle>
            <AlertDialogDescription>{t("确定删除「{0}」？", deleting?.name)}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("取消")}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={() => deleting && remove(deleting)}>
              {t("删除")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

function TemplateDialog({ template, onClose, onSaved }: { template: Template | null; onClose: () => void; onSaved: () => void }) {
  useI18n();
  const [form, setForm] = useState<Template | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setForm(template ? store.Template.createFrom({ ...template }) : null);
  }, [template]);

  function update<K extends keyof Template>(key: K, value: Template[K]) {
    setForm((f) => (f ? store.Template.createFrom({ ...f, [key]: value }) : f));
  }

  function insert(name: string) {
    if (!form) return;
    update("body", `${form.body}{{${name}}}`);
  }

  async function save() {
    if (!form?.name.trim()) {
      toast.error(t("请填写模板名称"));
      return;
    }
    setBusy(true);
    try {
      await api.saveTemplate(form);
      toast.success(t("模板已保存"));
      onSaved();
      onClose();
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={template !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{template?.id ? t("编辑模板") : t("新建模板")}</DialogTitle>
        </DialogHeader>
        {form && (
          <div className="flex flex-col gap-3">
            <div className="grid grid-cols-2 gap-3">
              <div className="flex flex-col gap-1.5">
                <Label>{t("名称")}</Label>
                <Input value={form.name} onChange={(e) => update("name", e.target.value)} autoFocus />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label>{t("分类")}</Label>
                <Input value={form.category} onChange={(e) => update("category", e.target.value)} placeholder={t("可选")} />
              </div>
            </div>
            <div className="flex flex-col gap-1.5">
              <Label>{t("主题")}</Label>
              <Input value={form.subject} onChange={(e) => update("subject", e.target.value)} />
            </div>
            <div className="flex flex-col gap-1.5">
              <div className="flex flex-wrap items-center gap-1">
                <Label className="mr-2">{t("正文")}</Label>
                {getBuiltinPlaceholders().map((p) => (
                  <Button key={p.name} type="button" variant="outline" size="sm" className="h-6 px-2 text-xs" onClick={() => insert(p.name)}>
                    {p.label}
                  </Button>
                ))}
              </div>
              <Textarea rows={12} value={form.body} onChange={(e) => update("body", e.target.value)} />
              <p className="text-muted-foreground text-xs">
                {t("自定义占位符写成")}{t("{{客户名称}}")} {t("这样的形式，套用模板时会让你填写。")}</p>
            </div>
          </div>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t("取消")}</Button>
          <Button onClick={save} disabled={busy}>
            {busy && <Loader2 className="size-4 animate-spin" />}
            {t("保存")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/* ---------------- 图片缓存 ---------------- */

function ImageCacheCard({ active }: { active: boolean }) {
  useI18n();
  const [size, setSize] = useState<number | null>(null);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    if (!active) return;
    api.getImageCacheSize().then(setSize).catch(() => {});
  }, [active]);

  async function clear() {
    setClearing(true);
    try {
      await api.clearImageCache();
      toast.success(t("已清除图片缓存"));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setClearing(false);
      api.getImageCacheSize().then(setSize).catch(() => {});
    }
  }

  return (
    <>
      <SectionTitle title={t("本机缓存")} small />
      <Card>
        <Row
          title={t("图片缓存")}
          desc={t("邮件里的远程图片与内嵌图片，再次打开邮件时不重新下载。上限 500 MB，超出后自动删除最久没看的。当前占用 {0}。", size === null ? "…" : fileSize(size) || "0 B")}
        >
          <Button variant="outline" size="sm" onClick={clear} disabled={clearing || !size}>
            {clearing ? <Loader2 className="size-4 animate-spin" /> : <Trash2 className="size-4" />}
            {t("清除")}</Button>
        </Row>
      </Card>
    </>
  );
}

/* ---------------- 账户 ---------------- */

function AccountSection({ active, onSignedOut }: { active: boolean; onSignedOut: () => void }) {
  useI18n();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [confirm, setConfirm] = useState(false);
  const [purgeOpen, setPurgeOpen] = useState(false);
  const [purgeText, setPurgeText] = useState("");
  const [purging, setPurging] = useState(false);
  const { settings, save } = useSettings(active);
  const excluded = new Set(settings?.unifiedExcludedAccounts ?? []);

  useEffect(() => {
    if (!active) return;
    const loadAccounts = () => api.listAccounts().then((a) => setAccounts(a ?? [])).catch(() => {});
    loadAccounts();
    return onEvent(Events.accountsChanged, loadAccounts);
  }, [active]);

  return (
    <>
      <SectionTitle title={t("账户")} />
      <SignInsCard
        active={active}
        accounts={accounts}
        onSignOut={() => setConfirm(true)}
        onSignedOut={onSignedOut}
      />

      {accounts.length > 1 && (
        <MailboxesCard
          accounts={accounts}
          excluded={excluded}
          disabled={!settings}
          onToggleUnified={(id, on) => {
            const next = new Set(excluded);
            if (on) next.delete(id);
            else next.add(id);
            save({ unifiedExcludedAccounts: [...next] });
          }}
        />
      )}

      <ImageCacheCard active={active} />

      {!isNative() && (<>
      <SectionTitle title={t("删除本机数据")} small />
      <Card className="border-destructive/40">
        <Row
          title={t("删除所有数据并退出")}
          desc={t("删除本机的邮件缓存、设置、日志、已下载的附件，以及系统钥匙串里的登录凭据与 AI 密钥，并取消开机自启和默认应用登记。服务器上的邮件、日历、联系人不受影响。")}
        >
          <Button
            variant="outline"
            size="sm"
            className="text-destructive hover:text-destructive"
            onClick={() => {
              setPurgeText("");
              setPurgeOpen(true);
            }}
          >
            <Trash2 className="size-4" />
            {t("删除所有数据")}</Button>
        </Row>
      </Card>
      </>)}

      <Dialog open={purgeOpen} onOpenChange={(o) => !purging && setPurgeOpen(o)}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>{t("删除本机所有数据")}</DialogTitle>
          </DialogHeader>
          <div className="flex flex-col gap-3 text-sm">
            <p className="text-muted-foreground leading-relaxed">
              {t("CZL Mail 会退出，并删除本机保存的全部内容：邮件缓存、设置、日志、已下载的附件与文件、登录凭据和 AI 密钥。 下次打开需要重新登录并重新同步。服务器上的数据不会被删除。")}</p>
            <p>
              {t("请输入")}<span className="font-medium">{t("删除")}</span> {t("确认：")}</p>
            <Input autoFocus value={purgeText} onChange={(e) => setPurgeText(e.target.value)} disabled={purging} />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setPurgeOpen(false)} disabled={purging}>
              {t("取消")}</Button>
            <Button
              variant="destructive"
              disabled={purgeText.trim() !== t("删除") || purging}
              onClick={async () => {
                setPurging(true);
                try {
                  await api.deleteAllData();
                } catch (err) {
                  toast.error(errorMessage(err));
                  setPurging(false);
                }
              }}
            >
              {purging && <Loader2 className="size-4 animate-spin" />}
              {t("删除并退出")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <AlertDialog open={confirm} onOpenChange={setConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("退出登录")}</AlertDialogTitle>
            <AlertDialogDescription>{t("会删除本机保存的应用专用密码。本地缓存的邮件保留，重新登录后无需重新下载。")}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("取消")}</AlertDialogCancel>
            <AlertDialogAction
              onClick={async () => {
                try {
                  await api.signOut();
                  clearSessionCaches();
                  onSignedOut();
                } catch (err) {
                  toast.error(errorMessage(err));
                }
              }}
            >
              {t("退出登录")}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

/* ---------------- 关于 ---------------- */

function AboutSection({ active }: { active: boolean }) {
  useI18n();
  const [version, setVersion] = useState("");
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);

  useEffect(() => {
    if (active) api.getVersion().then(setVersion).catch(() => {});
  }, [active]);

  useEffect(() => onEvent(Events.updateProgress, (p: { done: number; total: number }) => setProgress(p)), []);

  async function check() {
    setChecking(true);
    try {
      const res = await api.checkForUpdate();
      setInfo(res);
      if (!res.available) toast.success(res.release ? t("已是最新版本") : t("还没有发布版本"));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setChecking(false);
    }
  }

  async function install() {
    setInstalling(true);
    try {
      await api.installUpdate();
    } catch (err) {
      toast.error(errorMessage(err));
      setInstalling(false);
    }
  }

  return (
    <>
      <SectionTitle title={t("关于与更新")} />
      <Card>
        <div className="flex items-center gap-4">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src="/logo.svg" alt="" className="size-12 dark:hidden" />
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src="/logo-white.svg" alt="" className="hidden size-12 dark:block" />
          <div className="min-w-0 flex-1">
            <p className="font-semibold">CZL Mail</p>
            <p className="text-muted-foreground text-sm">{t("版本")} {version || "—"}</p>
          </div>
          {/* iOS 经 App Store / TestFlight 更新。 */}
          {canSelfUpdate() && (
          <Button variant="outline" size="sm" onClick={check} disabled={checking || installing}>
            {checking ? <Loader2 className="size-4 animate-spin" /> : <RefreshCw className="size-4" />}
            {t("检查更新")}</Button>
          )}
        </div>
        {info?.available && info.release && (
          <>
            <Divider />
            <div className="flex flex-col gap-2">
              <p className="text-sm font-medium">{t("发现新版本{0}", info.release.version)}</p>
              {info.release.notes && (
                <pre className="bg-secondary text-muted-foreground max-h-48 overflow-y-auto rounded-md p-3 font-sans text-xs whitespace-pre-wrap">
                  {info.release.notes}
                </pre>
              )}
              <div className="flex items-center gap-3">
                <Button onClick={install} disabled={installing || !info.release.assetUrl}>
                  {installing ? <Loader2 className="size-4 animate-spin" /> : <Download className="size-4" />}
                  {t("下载并安装")}</Button>
                {progress && progress.total > 0 && installing && (
                  <span className="text-muted-foreground text-xs tabular-nums">
                    {Math.round((progress.done / progress.total) * 100)}%
                  </span>
                )}
                {!info.release.assetUrl && <span className="text-muted-foreground text-xs">{t("此版本没有适用于本系统的安装包")}</span>}
              </div>
              <p className="text-muted-foreground text-xs">
                {nativePlatform() === "android"
                  ? t("下载后会校验安装包的 SHA-256，再交给系统安装。首次更新需要允许 CZL Mail 安装应用。")
                  : t("下载后会校验安装包的 SHA-256，安装完成后自动重新打开。")}
              </p>
            </div>
          </>
        )}
      </Card>
      <Card>
        <Row title={t("更新日志")} desc={t("每个版本新增了什么、修了什么")}>
          <Button variant="outline" size="sm" onClick={() => BrowserOpenURL(CHANGELOG_URL)}>
            <ScrollText className="size-4" />
            {t("查看更新日志")}<ExternalLink className="size-3.5" />
          </Button>
        </Row>
        <Divider />
        <Row title={t("开源项目")} desc={t("源代码、发布记录与问题反馈（AGPL-3.0）")}>
          <Button variant="outline" size="sm" onClick={() => BrowserOpenURL(GITHUB_URL)}>
            <Code2 className="size-4" />
            GitHub
            <ExternalLink className="size-3.5" />
          </Button>
        </Row>
        <Divider />
        <Row title={t("反馈与交流")} desc={t("使用中遇到问题或有建议，欢迎到论坛的反馈帖留言")}>
          <Button variant="outline" size="sm" onClick={() => BrowserOpenURL(FORUM_URL)}>
            <MessageSquare className="size-4" />
            {t("去论坛反馈")}<ExternalLink className="size-3.5" />
          </Button>
        </Row>
      </Card>
      <p className="text-muted-foreground text-xs leading-relaxed">
        {t("CZL Mail 是为 Stalwart 打造的原生 JMAP 桌面客户端：邮件、日历、通讯录、文件、系统通知、AI 助手与 MCP 接入。")}</p>
    </>
  );
}

