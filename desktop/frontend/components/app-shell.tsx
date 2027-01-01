"use client";

import { t, tContext } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Bot, CalendarDays, CircleArrowUp, Ellipsis, FolderOpen, LoaderCircle, ListTodo, Mail, NotebookPen, PanelRight, Settings, UsersRound } from "lucide-react";
import { NotesShell } from "@/components/notes/notes-shell";
import { flushNotes, noteApi, noteEvents, type NoteConfig } from "@/lib/notes/api";

import { AssistantShell } from "@/components/assistant/assistant-shell";
import { CalendarShell } from "@/components/calendar/calendar-shell";
import { ContactsShell } from "@/components/contacts/contacts-shell";
import { FilesShell } from "@/components/files/files-shell";
import { Integration } from "@/components/integration";
import { MailShell } from "@/components/mail-shell";
import { SettingsShell } from "@/components/settings/settings-shell";
import { MAIN_MIN_WIDTH, SidePanel } from "@/components/side-panel/side-panel";
import { TodoShell } from "@/components/todo/todo-shell";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  ContextMenu,
  ContextMenuCheckboxItem,
  ContextMenuContent,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { UnreadBadge } from "@/components/unread-badge";
import { useCompact } from "@/lib/use-compact";
import { installKeyboardInset } from "@/lib/keyboard-inset";
import { installSheetDrag } from "@/lib/sheet-drag";
import { installStatusTap } from "@/lib/status-tap";
import { installNativeContextMenuGuard } from "@/lib/native-context-menu";
import { ModuleActive, useImmersiveHeld } from "@/lib/immersive";
import { cn } from "@/lib/utils";
import { SELECTED_NAV } from "@/lib/selection";
import { toast } from "sonner";

import { anyAccountSupports, useAccounts, type Feature } from "@/lib/account-features";
import { useMessageMarksState } from "@/lib/message-tags";
import { Events, api, errorMessage, onEvent, type UpdateInfo } from "@/lib/api";
import { listen, send, type Module } from "@/lib/app-bus";
import { nativePlatform } from "@/lib/native-bridge";
import {
  PANEL_SECTIONS,
  sectionLabel,
  setSectionShown,
  updateSidePanel,
  useSidePanel,
  visibleSections,
  type PanelSection,
} from "@/lib/side-panel";

const MODULE_KEY = "czlmail.module";

// macOS 习惯用 ⌘ 而不是 Ctrl 作组合键; 两个都认, 提示按平台显示。
const MOD = typeof navigator !== "undefined" && /Mac/i.test(navigator.userAgent) ? "⌘" : "Ctrl+";

/** 依赖服务器能力的模块: 所有账号都不支持时整个隐藏, 部分支持时模块内只列支持的账号。 */
const MODULE_FEATURE: Partial<Record<Module, Feature>> = { calendar: "calendars", contacts: "contacts", files: "files" };

const getNav: () => ({ id: Module; label: string; icon: typeof Mail; shortcut: string }[]) = () => ([
  { id: "mail", label: t("邮件"), icon: Mail, shortcut: `${MOD}1` },
  { id: "todo", label: tContext("module", "待办"), icon: ListTodo, shortcut: `${MOD}7` },
  { id: "calendar", label: t("日历"), icon: CalendarDays, shortcut: `${MOD}2` },
  { id: "contacts", label: t("通讯录"), icon: UsersRound, shortcut: `${MOD}3` },
  { id: "files", label: t("文件"), icon: FolderOpen, shortcut: `${MOD}4` },
  { id: "notes", label: t("笔记"), icon: NotebookPen, shortcut: `${MOD}6` },
]);

/**
 * 应用外壳：最左侧的模块导航栏加各模块。
 *
 * 模块常驻挂载、切换时只是隐藏：邮件列表的滚动位置、日历的视图与日期这些状态
 * 在切来切去时不该丢。
 */
export function AppShell({ onSignedOut }: { onSignedOut: () => void }) {
  useI18n();
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  // 各账号收件箱未读总数(不含静音账号), 与托盘角标同源: 在别的模块里也要看得到有新信。
  const [unread, setUnread] = useState(0);
  const [module, setModule] = useState<Module>("mail");
  const currentModule = useRef<Module>("mail");
  const notesGate = useRef(false);
  const [notesEnabled, setNotesEnabled] = useState(false);
  const accounts = useAccounts();
  // 服务器能力隐藏掉的模块。go 与快捷键经 ref 读, 不必随账号变化重建。
  const hidden = useMemo(
    () => new Set((Object.keys(MODULE_FEATURE) as Module[]).filter((m) => !anyAccountSupports(accounts, MODULE_FEATURE[m]!))),
    [accounts],
  );
  const hiddenRef = useRef<Set<Module>>(hidden);
  // 未打开过的模块不挂载，避免启动时一次性拉取全部数据。
  const [visited, setVisited] = useState<Set<Module>>(() => new Set(["mail"]));
  const compact = useCompact();
  useEffect(() => installKeyboardInset(), []);
  useEffect(() => installSheetDrag(), []);
  useEffect(() => installStatusTap(), []);
  // 界面没有自己菜单的地方不弹出 WebView 的「后退 / 刷新 / 另存为 / 打印」。
  useEffect(() => installNativeContextMenuGuard(), []);
  const [installing, setInstalling] = useState(false);
  const installingRef = useRef(false);

  // 右侧面板: 放得下时是一列 (开关记在本机), 放不下时是临时的浮层 (peek, 不记)。
  const panel = useSidePanel();
  const viewport = useViewportWidth();
  // 模块栏的实际宽度 (macOS 上加宽), 不另记一份数字。
  const rail = useRef<HTMLElement>(null);
  const railWidth = useElementWidth(rail, 56);
  const roomy = viewport - railWidth - panel.width >= MAIN_MIN_WIDTH;
  const [peek, setPeek] = useState(false);
  const [peekRoomy, setPeekRoomy] = useState(roomy);
  if (peekRoomy !== roomy) {
    // 窗口拉宽后浮层就不要了, 再变窄时也不自己冒出来。
    setPeekRoomy(roomy);
    setPeek(false);
  }
  const panelToggle = useRef<HTMLButtonElement>(null);
  const { taskFlags } = useMessageMarksState();
  const panelAvailable = useMemo(() => {
    const calendars = anyAccountSupports(accounts, "calendars");
    const out = new Set<PanelSection>(calendars ? ["month", "agenda"] : []);
    // 待办: 任务存在日历里; 没有日历时还可以只列旗标邮件。
    if (calendars || taskFlags) out.add("todo");
    return out;
  }, [accounts, taskFlags]);
  const panelSections = visibleSections(panel, module, panelAvailable);
  const panelAllOff = !PANEL_SECTIONS.some((s) => panel.sections[s]);
  // 都没勾时开关照样在 (点了全部勾回来); 勾了的都与当前模块重复时开关隐藏。
  const panelToggleShown = !compact && (panelAllOff ? panelAvailable.size > 0 : panelSections.length > 0);
  const panelShown = !compact && panelSections.length > 0 && (roomy ? panel.open : peek);
  const togglePanel = useCallback(() => {
    if (panelAllOff) {
      updateSidePanel(() => ({
        sections: Object.fromEntries(PANEL_SECTIONS.map((s) => [s, true])) as Record<PanelSection, boolean>,
        open: true,
      }));
      if (!roomy) setPeek(true);
      return;
    }
    if (roomy) updateSidePanel((p) => ({ open: !p.open }));
    else setPeek((v) => !v);
  }, [panelAllOff, roomy]);
  const closePanel = useCallback(() => {
    if (roomy) updateSidePanel(() => ({ open: false }));
    else setPeek(false);
  }, [roomy]);
  const togglePanelRef = useRef(togglePanel);
  useEffect(() => {
    togglePanelRef.current = panelToggleShown ? togglePanel : () => {};
  }, [togglePanel, panelToggleShown]);

  // 提示里的「立即更新」与侧栏的「更新」按钮共用; 下载中再点不重复发起。
  const install = useCallback(() => {
    if (installingRef.current) return;
    installingRef.current = true;
    setInstalling(true);
    const android = nativePlatform() === "android";
    toast.dismiss("update-available");
    toast.loading(t("正在下载更新…"), { id: "update-install" });
    api
      .installUpdate()
      // 桌面端装完会退出并重新打开; Android 交给系统安装器后就返回, 由用户在安装器里确认。
      .then(() => android && toast.success(t("已交给系统安装器，按提示完成更新。"), { id: "update-install" }))
      .catch((err) => toast.error(errorMessage(err), { id: "update-install" }))
      .finally(() => {
        installingRef.current = false;
        setInstalling(false);
      });
  }, []);

  // Navigation must not unmount or hide a failed save without letting the user recover it.
  const go = useCallback(async (m: Module) => {
    if (m === "notes" && !notesGate.current) return;
    if (hiddenRef.current.has(m)) return;
    try {
      if (currentModule.current === "notes" && m !== "notes") await flushNotes();
    } catch (err) { toast.error(errorMessage(err)); return; }
    currentModule.current = m;
    setModule(m);
    setVisited((v) => (v.has(m) ? v : new Set(v).add(m)));
    try { localStorage.setItem(MODULE_KEY, m); } catch { /* Ignore unavailable preference storage. */ }
  }, []);

  useEffect(() => {
    const apply = (config: NoteConfig) => {
      notesGate.current = config.enabled; setNotesEnabled(config.enabled);
      if (!config.enabled && currentModule.current === "notes") {
        currentModule.current = "mail"; setModule("mail"); localStorage.setItem(MODULE_KEY, "mail");
      }
    };
    void noteApi.config().then((config) => {
      apply(config);
      if (config.enabled && localStorage.getItem(MODULE_KEY) === "notes") void go("notes");
    }).catch((err) => toast.error(errorMessage(err)));
    return onEvent(noteEvents.config, apply);
  }, [go]);

  // 账号能力读到之前先按都支持显示; 读到后当前模块被藏掉 (上次停在日历、账号不再支持) 时回到邮件。
  useEffect(() => {
    hiddenRef.current = hidden;
    if (hidden.has(currentModule.current)) void go("mail");
  }, [hidden, go]);

  useEffect(() => {
    api.getUnreadTotal().then(setUnread).catch(() => {});
    return onEvent(Events.unread, (n: number) => setUnread(n));
  }, []);

  useEffect(() => {
    try {
      const saved = localStorage.getItem(MODULE_KEY) as Module | null;
      if (saved && saved !== "settings" && (saved === "assistant" || getNav().some((n) => n.id === saved))) void go(saved);
    } catch {
      // 忽略
    }
  }, [go]);

  useEffect(() => {
    const offNav = listen("navigate", ({ module }) => go(module));
    // 点系统通知时切到对应模块; 具体定位由模块自己监听同一事件完成 (邮件走打开请求队列, 见 integration.tsx)。
    const offEvent = onEvent(Events.openEvent, () => go("calendar"));
    const openAbout = () => {
      go("settings");
      // 设置模块可能刚挂载, 等它订阅后再发。
      setTimeout(() => send("openSettings", { section: "about" }), 0);
    };
    const android = nativePlatform() === "android";
    const announce = (info: UpdateInfo) => {
      setUpdate(info);
      // 关掉提示后, 侧栏 (窄屏是「更多」菜单) 里的「更新」按钮一直在, 随时可以装。
      toast.info(t("CZL Mail {0} 已发布", info.release?.version ?? ""), {
        id: "update-available",
        duration: Infinity,
        description: android
          ? t("更新会自动下载并校验，再交给系统安装。")
          : t("更新会自动下载、校验并重新打开程序。"),
        action: { label: t("立即更新"), onClick: install },
        cancel: { label: t("稍后"), onClick: () => {} },
      });
    };
    api
      .getPendingUpdate()
      .then((info) => info?.available && announce(info))
      .catch(() => {});
    const offUpdate = onEvent(Events.updateAvailable, announce);
    const offOpenUpdate = onEvent(Events.openUpdate, openAbout);

    function onKey(e: KeyboardEvent) {
      // 右侧面板开关。按 code 认键, 换键盘布局也是同一个键。
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.code === "KeyP") {
        e.preventDefault();
        togglePanelRef.current();
        return;
      }
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (e.key === ",") {
        e.preventDefault();
        go("settings");
        return;
      }
      // Shortcuts are explicit: moving AI to the bottom or hiding notes never renumbers them.
      const shortcuts: Record<string, Module> = { "1": "mail", "2": "calendar", "3": "contacts", "4": "files", "5": "assistant", "6": "notes", "7": "todo" };
      const target = shortcuts[e.key];
      if (target && (target !== "notes" || notesGate.current)) {
        e.preventDefault(); void go(target);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => {
      offNav();
      offEvent();
      offUpdate();
      offOpenUpdate();
      window.removeEventListener("keydown", onKey);
    };
  }, [go, install]);

  const nav = getNav().filter((item) => (item.id !== "notes" || notesEnabled) && !hidden.has(item.id));

  return (
    <div className="relative flex h-full flex-col md:flex-row">
      {/* 整条模块栏的空白处都能拖动窗口。Windows 与浏览器里栏顶是 Logo。
          macOS 桌面端 (html.mac.desktop) 不放 Logo, 红绿灯 (x 7–61, 中线 24px, 见 src-tauri/src/window.rs) 占着栏顶这一行:
          栏加宽到 68px (两侧各留 7px), 按钮从 48px 以下开始; 全屏时红绿灯消失, 让位取消, 按钮顶到最上面。 */}
      <nav
        ref={rail}
        className="titlebar border-border bg-sidebar hidden w-14 shrink-0 flex-col items-center gap-1 border-r py-3 md:flex [.mac.desktop_&]:w-17 [.mac.desktop_&]:pt-12 [.mac.desktop.fullscreen_&]:w-14 [.mac.desktop.fullscreen_&]:pt-1"
        aria-label={t("模块")}
      >
        {/* eslint-disable-next-line @next/next/no-img-element */}
        <img src="/logo.svg" alt="CZL Mail" className="mb-3 size-8 dark:hidden [.mac.desktop_&]:hidden" />
        {/* eslint-disable-next-line @next/next/no-img-element */}
        <img src="/logo-white.svg" alt="CZL Mail" className="mb-3 hidden size-8 dark:block [.mac.desktop_&]:hidden" />
        {nav.map((item) => (
          <RailButton
            key={item.id}
            item={item}
            active={module === item.id}
            onClick={() => go(item.id)}
            count={item.id === "mail" ? unread : 0}
          />
        ))}
        <div className="flex-1" />
        {update?.available && (
          <UpdateRailButton version={update.release?.version ?? ""} busy={installing} onClick={install} />
        )}
        {panelToggleShown && (
          <PanelRailButton ref={panelToggle} pressed={panelShown} available={panelAvailable} onClick={togglePanel} />
        )}
        <RailButton item={{ label: t("AI 助手"), icon: Bot, shortcut: `${MOD}5` }} active={module === "assistant"} onClick={() => void go("assistant")} />
        <RailButton
          item={{ label: t("设置"), icon: Settings, shortcut: `${MOD},` }}
          active={module === "settings"}
          onClick={() => go("settings")}
        />
      </nav>

      <main className="relative min-w-0 flex-1">
        <Pane show={module === "mail"}>
          <MailShell active={module === "mail"} onSignedOut={onSignedOut} />
        </Pane>
        {visited.has("todo") && (
          <Pane show={module === "todo"}>
            <TodoShell active={module === "todo"} />
          </Pane>
        )}
        {visited.has("calendar") && (
          <Pane show={module === "calendar"}>
            <CalendarShell active={module === "calendar"} />
          </Pane>
        )}
        {visited.has("contacts") && (
          <Pane show={module === "contacts"}>
            <ContactsShell active={module === "contacts"} />
          </Pane>
        )}
        {visited.has("files") && (
          <Pane show={module === "files"}>
            <FilesShell active={module === "files"} />
          </Pane>
        )}
        {notesEnabled && visited.has("notes") && (
          <Pane show={module === "notes"}><NotesShell active={module === "notes"} /></Pane>
        )}
        {visited.has("assistant") && (
          <Pane show={module === "assistant"}>
            <AssistantShell active={module === "assistant"} />
          </Pane>
        )}
        {visited.has("settings") && (
          <Pane show={module === "settings"}>
            <SettingsShell active={module === "settings"} onSignedOut={onSignedOut} />
          </Pane>
        )}
      </main>
      {panelShown && (
        <SidePanel
          module={module}
          sections={panelSections}
          mode={roomy ? "column" : "overlay"}
          onClose={closePanel}
          toggleRef={panelToggle}
          taskFlags={taskFlags}
        />
      )}
      {compact && (
        <BottomNav
          items={nav}
          module={module}
          unread={unread}
          update={update?.available ? { version: update.release?.version ?? "", busy: installing, install } : null}
          onSelect={(m) => {
            // 再点一次「邮件」回到顶部, 已在顶部时回到全部账号的收件箱。
            if (m === "mail" && module === "mail") send("mailHome", {});
            else void go(m);
          }}
        />
      )}
      <Integration />
    </div>
  );
}

function Pane({ show, children }: { show: boolean; children: React.ReactNode }) {
  useI18n();
  return (
    <ModuleActive.Provider value={show}>
      <div data-module-pane="" className={cn("absolute inset-0", !show && "hidden")}>{children}</div>
    </ModuleActive.Provider>
  );
}

function RailButton({
  item,
  active,
  onClick,
  badge,
  count = 0,
}: {
  item: { label: string; icon: typeof Mail; shortcut: string };
  active: boolean;
  onClick: () => void;
  badge?: boolean;
  /** 数字角标, 比 badge 的红点优先。 */
  count?: number;
}) {
  useI18n();
  const Icon = item.icon;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          onClick={onClick}
          aria-label={count > 0 ? t("{0}（{1} 封未读）", item.label, count) : item.label}
          aria-current={active ? "page" : undefined}
          className={cn(
            "text-muted-foreground relative flex size-10 items-center justify-center rounded-md transition-colors",
            "hover:bg-muted hover:text-foreground focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
            active && SELECTED_NAV,
          )}
        >
          <Icon className="size-5" />
          {count > 0 ? (
            <UnreadBadge count={count} className="ring-sidebar absolute top-0.5 right-0.5 ring-2" />
          ) : badge && <span className="bg-destructive ring-sidebar absolute top-1.5 right-1.5 size-2 rounded-full ring-2" />}
        </button>
      </TooltipTrigger>
      <TooltipContent side="right">
        {item.label}
        {item.shortcut && <span className="text-muted-foreground ml-2 text-xs">{item.shortcut}</span>}
      </TooltipContent>
    </Tooltip>
  );
}

function subscribeResize(onChange: () => void) {
  window.addEventListener("resize", onChange);
  return () => window.removeEventListener("resize", onChange);
}

/** 窗口内容区宽度, 决定右侧面板放成一列还是浮层。 */
function useViewportWidth(): number {
  return useSyncExternalStore(subscribeResize, () => document.documentElement.clientWidth, () => 1440);
}

/** 元素的边框盒宽度, 随布局变化更新; 量到之前用 fallback。 */
function useElementWidth(ref: React.RefObject<HTMLElement | null>, fallback: number): number {
  const [width, setWidth] = useState(fallback);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setWidth(el.offsetWidth));
    observer.observe(el);
    return () => observer.disconnect();
  }, [ref]);
  return width;
}

/**
 * 模块栏下方、AI 助手上面的右侧面板开关。它不是模块, 所以开着时显示按下的样子, 不用「当前模块」的高亮。
 * 右键可以选面板里显示哪些部分。
 */
function PanelRailButton({
  ref,
  pressed,
  available,
  onClick,
}: {
  ref: React.Ref<HTMLButtonElement>;
  pressed: boolean;
  available: ReadonlySet<PanelSection>;
  onClick: () => void;
}) {
  useI18n();
  const prefs = useSidePanel();
  return (
    <ContextMenu>
      <Tooltip>
        <ContextMenuTrigger asChild>
          <TooltipTrigger asChild>
            <button
              ref={ref}
              type="button"
              onClick={onClick}
              aria-label={t("侧边面板")}
              aria-pressed={pressed}
              className={cn(
                "text-muted-foreground relative flex size-10 items-center justify-center rounded-md transition-colors",
                "hover:bg-muted hover:text-foreground focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
                pressed && "bg-muted text-foreground",
              )}
            >
              <PanelRight className="size-5" />
            </button>
          </TooltipTrigger>
        </ContextMenuTrigger>
        <TooltipContent side="right">
          {t("侧边面板")}
          <span className="text-muted-foreground ml-2 text-xs">{MOD + "Shift+P"}</span>
        </TooltipContent>
      </Tooltip>
      <ContextMenuContent className="min-w-44">
        {PANEL_SECTIONS.filter((s) => available.has(s)).map((s) => (
          <ContextMenuCheckboxItem
            key={s}
            checked={prefs.sections[s]}
            onCheckedChange={(on) => setSectionShown(s, on === true)}
            onSelect={(e) => e.preventDefault()}
          >
            {sectionLabel(s)}
          </ContextMenuCheckboxItem>
        ))}
      </ContextMenuContent>
    </ContextMenu>
  );
}

/**
 * 有新版本时常驻在侧栏下方的「更新」按钮, 点一下直接下载安装 (与提示里的「立即更新」相同)。
 * 提示被关掉或错过后, 不必再进设置找。
 */
function UpdateRailButton({ version, busy, onClick }: { version: string; busy: boolean; onClick: () => void }) {
  useI18n();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          onClick={onClick}
          disabled={busy}
          aria-label={t("更新到 {0}", version)}
          className={cn(
            // 不用品牌浅底: 那是「当前模块」的选中态, 按钮会被看成选中了。
            "text-brand-strong mb-1 flex w-11 flex-col items-center gap-1 rounded-md py-1.5 text-[10px] leading-none font-medium transition-colors",
            "hover:bg-muted focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none disabled:opacity-60",
          )}
        >
          {busy ? <LoaderCircle className="size-4 animate-spin" /> : <CircleArrowUp className="size-4" />}
          {t("更新")}
        </button>
      </TooltipTrigger>
      <TooltipContent side="right">{busy ? t("正在下载更新…") : t("更新到 {0}", version)}</TooltipContent>
    </Tooltip>
  );
}

/** 窄屏底部固定显示的模块 (按这个顺序取前 4 个可用的), 其余收进「更多」。 */
const BOTTOM_PRIMARY: Module[] = ["mail", "todo", "calendar", "notes", "contacts", "files"];
const BOTTOM_SLOTS = 4;

/**
 * 窄屏的底部模块栏, 替代左侧竖栏; 底部留出 Home 指示条的安全区。
 * 固定 4 个常用模块 (邮件、待办、日历、笔记; 没开笔记时由通讯录补上), 其余与设置收进「更多」菜单:
 * 通讯录、文件多半从邮件里跳过去 (点发件人、打开附件), 不必占底部的位置。
 * 不放 AI 助手: 它管的是 MCP, 要本机 AI 客户端连进来, 手机上没有意义。
 */
function BottomNav({
  items,
  module,
  unread,
  update,
  onSelect,
}: {
  items: { id: Module; label: string; icon: typeof Mail }[];
  module: Module;
  unread: number;
  /** 有新版本时「更多」上挂红点, 菜单第一项是「更新」(点了直接装)。 */
  update: { version: string; busy: boolean; install: () => void } | null;
  onSelect: (m: Module) => void;
}) {
  useI18n();
  const immersive = useImmersiveHeld();
  const primaryIds = BOTTOM_PRIMARY.filter((id) => items.some((i) => i.id === id)).slice(0, BOTTOM_SLOTS);
  const primary = primaryIds.map((id) => items.find((i) => i.id === id)!);
  const updateBadge = !!update;
  const more: { id: Module; label: string; icon: typeof Mail }[] = [
    ...items.filter((i) => !primaryIds.includes(i.id)),
    { id: "settings", label: t("设置"), icon: Settings },
  ];
  const moreActive = more.some((i) => i.id === module);
  // 尺寸与选中态两端一致: 56px 高、图标 24、11px 字, 当前模块用品牌深色 (与桌面模块栏的选中字色一致)。
  const slot = "text-muted-foreground relative active:bg-muted flex h-14 min-w-0 flex-1 flex-col items-center justify-center gap-0.5 text-[11px] font-medium";
  const current = "text-brand-strong";
  // 多选时底部换成批量操作 (lib/immersive.ts); 阅读与写信是盖住整屏的页面, 不用让。
  if (immersive) return null;
  return (
    <nav
      className="border-border bg-card flex shrink-0 border-t pb-[env(safe-area-inset-bottom)] [html.keyboard-open_&]:hidden"
      aria-label={t("模块")}
    >
      {primary.map((item) => {
        const Icon = item.icon;
        const active = module === item.id;
        const count = item.id === "mail" ? unread : 0;
        return (
          <button
            key={item.id}
            type="button"
            onClick={() => onSelect(item.id)}
            aria-current={active ? "page" : undefined}
            className={cn(slot, active && current)}
          >
            <span className="relative">
              <Icon className="size-6" strokeWidth={active ? 2.2 : 1.8} />
              {count > 0 && <UnreadBadge count={count} className="ring-sidebar absolute -top-1.5 -right-3 ring-2" />}
            </span>
            <span className="max-w-full truncate px-0.5">{item.label}</span>
          </button>
        );
      })}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button type="button" aria-current={moreActive ? "page" : undefined} className={cn(slot, moreActive && current)}>
            <span className="relative">
              <Ellipsis className="size-6" strokeWidth={moreActive ? 2.2 : 1.8} />
              {updateBadge && <span className="bg-destructive ring-sidebar absolute -top-0.5 -right-0.5 size-2 rounded-full ring-2" />}
            </span>
            <span className="max-w-full truncate px-0.5">{t("更多")}</span>
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="end" sideOffset={6} className="min-w-44">
          {update && (
            <DropdownMenuItem disabled={update.busy} onSelect={update.install} className="text-brand-strong [&_svg]:text-brand-strong">
              {update.busy ? <LoaderCircle className="animate-spin" /> : <CircleArrowUp />}
              <span className="flex-1">{update.busy ? t("正在下载更新…") : t("更新到 {0}", update.version)}</span>
            </DropdownMenuItem>
          )}
          {more.map((item) => {
            const Icon = item.icon;
            return (
              <DropdownMenuItem
                key={item.id}
                onSelect={() => onSelect(item.id)}
                className={cn(
                  // 菜单项的高亮走 focus, 当前模块高亮时保持选中底。
                  module === item.id && cn(SELECTED_NAV, "focus:bg-brand-soft focus:text-brand-strong not-data-[variant=destructive]:focus:**:text-brand-strong"),
                )}
              >
                <Icon />
                <span className="flex-1">{item.label}</span>
              </DropdownMenuItem>
            );
          })}
        </DropdownMenuContent>
      </DropdownMenu>
    </nav>
  );
}
