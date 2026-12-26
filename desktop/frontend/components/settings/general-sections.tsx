"use client";

import { getLocale, t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useState } from "react";
import { ChevronDown, ExternalLink, Monitor, Moon, Sun } from "lucide-react";
import { toast } from "sonner";

import { LanguageSelect } from "@/components/language-select";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { OptionSelect } from "@/components/option-select";
import { Card, Divider, Row, SectionTitle, useSettings } from "@/components/settings/ui";
import { api, errorMessage, type Account, type IntegrationStatus } from "@/lib/api";
import { useAppearance, type ThemePreference } from "@/lib/theme";
import { isNative } from "@/lib/native-bridge";
import { clearAvatarCache } from "@/lib/avatar-cache";
import { primaryPersonal, useAccounts as useAllAccounts } from "@/lib/account-features";
import { accountName, useAccountLooks } from "@/lib/account-looks";
import { languageName, onSpellSettingsChange, spellSettings, type SpellSettings } from "@/lib/spellcheck";
import { DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { czechLayoutSetting, setCzechLayout, type CzechLayoutSetting } from "@/lib/keyboard-layout";
import { PANEL_SECTIONS, sectionLabel, setSectionShown, useSidePanel } from "@/lib/side-panel";
import { clearConversationFolders, useConversationFolders } from "@/lib/conversation-view";

export function AppearanceSection({ active }: { active: boolean }) {
  useI18n();
  const { theme, setTheme, bodyAppearance, setBodyAppearance } = useAppearance();
  const { settings, save } = useSettings(active);

  return (
    <>
      <SectionTitle title={t("外观")} />
      <Card>
        <Row title={t("语言")} desc={t("选择界面语言，立即生效并保存在此设备")}>
          <LanguageSelect />
        </Row>
        <Divider />
        <Row title={t("界面主题")} desc={t("跟随系统时，Windows 切换深浅色后界面会同步变化")}>
          <ToggleGroup type="single" variant="outline" size="sm" value={theme} onValueChange={(v) => v && setTheme(v as ThemePreference)}>
            <ToggleGroupItem value="system" aria-label={t("跟随系统")}>
              <Monitor className="size-4" />
            </ToggleGroupItem>
            <ToggleGroupItem value="light" aria-label={t("亮色")}>
              <Sun className="size-4" />
            </ToggleGroupItem>
            <ToggleGroupItem value="dark" aria-label={t("暗色")}>
              <Moon className="size-4" />
            </ToggleGroupItem>
          </ToggleGroup>
        </Row>
        <Divider />
        <Row title={t("邮件正文始终亮色")} desc={t("多数营销与通知邮件按白底设计，暗色主题下也用白色纸面显示正文")}>
          <Switch checked={bodyAppearance === "light"} onCheckedChange={(on) => setBodyAppearance(on ? "light" : "follow")} />
        </Row>
        <Divider />
        <Row title={t("显示发件人头像")} desc={t("头像由本程序代理获取（Gravatar、发件方网站图标），发件方看不到你的 IP；关闭后显示首字母")}>
          <Switch checked={!!settings?.senderAvatars} disabled={!settings} onCheckedChange={(on) => {
              // 已显示的头像在内存里, 关掉后要撤下; 打开时也重新取。等设置存好再清, 否则重新取时后端还没关。
              void save({ senderAvatars: on }).then(clearAvatarCache);
            }} />
        </Row>
        {!isNative() && (
          <>
            <Divider />
            <SidePanelRow />
          </>
        )}
      </Card>
    </>
  );
}

/** 右侧面板显示哪些部分 (手机上没有右侧面板, 只在桌面端显示), 与面板「…」菜单、模块栏按钮的右键菜单是同一份设置 (只存这台机器)。 */
function SidePanelRow() {
  useI18n();
  const prefs = useSidePanel();
  const shown = PANEL_SECTIONS.filter((s) => prefs.sections[s]);
  return (
    <Row title={t("侧边面板")} desc={t("在窗口右侧显示小月历、议程和待办，用左侧模块栏里 AI 助手上方的按钮打开；只保存在这台设备")}>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="sm" className="max-w-56 justify-between gap-2">
            <span className="truncate">{shown.length > 0 ? shown.map(sectionLabel).join(", ") : t("不显示")}</span>
            <ChevronDown className="size-3.5 shrink-0" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-56">
          {PANEL_SECTIONS.map((s) => (
            <DropdownMenuCheckboxItem
              key={s}
              checked={prefs.sections[s]}
              onCheckedChange={(on) => setSectionShown(s, on === true)}
              onSelect={(e) => e.preventDefault()}
            >
              {sectionLabel(s)}
            </DropdownMenuCheckboxItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
    </Row>
  );
}

export function NotificationsSection({ active }: { active: boolean }) {
  useI18n();
  const { settings, save } = useSettings(active);
  const [accounts, setAccounts] = useState<Account[]>([]);
  // 有多个登录时, 附加登录的邮箱标出服务器, 两个登录的个人邮箱才分得清。
  const [servers, setServers] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!active) return;
    api
      .listAccounts()
      .then((list) => setAccounts(list ?? []))
      .catch(() => setAccounts([]));
    api
      .listSignIns()
      .then((list) => setServers(Object.fromEntries((list ?? []).map((s) => [s.id, s.server]))))
      .catch(() => setServers({}));
  }, [active]);

  const muted = new Set(settings?.mutedMailAccounts ?? []);
  const mailOn = !!settings?.notifyMail;

  return (
    <>
      <SectionTitle
        title={t("通知")}
        desc={isNative() ? t("使用系统通知。程序在前台或刚切到后台时同步到的新邮件会弹出通知。") : t("使用系统通知中心。关闭主窗口后程序驻留托盘，仍会收到通知。")}
      />
      <Card>
        <Row title={t("新邮件通知")} desc={t("只通知收件箱里的来信；自己发出的邮件（任一发件身份）不通知。点击通知直接打开这封邮件")}>
          <Switch checked={mailOn} disabled={!settings} onCheckedChange={(on) => save({ notifyMail: on })} />
        </Row>
        <Divider />
        <Row title={t("日程提醒")} desc={t("按日程上设置的提醒时间通知；在服务器上设置的提醒与其它设备一致")}>
          <Switch checked={!!settings?.notifyEvents} disabled={!settings} onCheckedChange={(on) => save({ notifyEvents: on })} />
        </Row>
        <Divider />
        <Row title={t("任务到期提醒")} desc={t("未完成的任务到截止时间时通知，全天任务在当天早上 9 点；任务自带提醒时按它的时间")}>
          <Switch checked={!!settings?.notifyTasks} disabled={!settings} onCheckedChange={(on) => save({ notifyTasks: on })} />
        </Row>
      </Card>

      {accounts.length > 1 && (
        <>
          <SectionTitle title={t("按邮箱设置")} desc={t("共享邮箱来信多时可以单独关闭，邮件照常同步，只是不弹通知。")} small />
          <Card className="gap-0 p-0">
            {accounts.map((a, i) => (
              <div key={a.id} className={i > 0 ? "border-border border-t px-4 py-2.5" : "px-4 py-2.5"}>
                <Row
                  title={a.name}
                  desc={(a.isPersonal ? t("个人邮箱") : t("共享邮箱")) + (a.signIn && servers[a.signIn] ? ` · ${servers[a.signIn]}` : "")}
                >
                  <Switch
                    checked={mailOn && !muted.has(a.id)}
                    disabled={!settings || !mailOn}
                    onCheckedChange={(on) => {
                      const next = new Set(muted);
                      if (on) next.delete(a.id);
                      else next.add(a.id);
                      save({ mutedMailAccounts: [...next] });
                    }}
                  />
                </Row>
              </div>
            ))}
          </Card>
        </>
      )}
    </>
  );
}

export function IntegrationSection({ active }: { active: boolean }) {
  useI18n();
  const [status, setStatus] = useState<IntegrationStatus | null>(null);

  useEffect(() => {
    if (active)
      api
        .getIntegrationStatus()
        .then(setStatus)
        .catch(() => setStatus(null));
  }, [active]);

  const mac = status?.platform === "darwin";

  if (status && !status.supported) {
    return (
      <>
        <SectionTitle title={t("默认应用与启动")} />
        <Card>
          <p className="text-muted-foreground text-sm">{t("当前系统暂不支持这些设置。")}</p>
        </Card>
      </>
    );
  }

  return (
    <>
      <SectionTitle title={t("默认应用与启动")} />
      <Card>
        <Row
          title={t("开机自动启动")}
          desc={t("登录系统后在后台启动并驻留{0}，新邮件和日程提醒能及时送达", mac ? t("菜单栏") : t("托盘"))}
        >
          <Switch
            checked={!!status?.autostart}
            disabled={!status}
            onCheckedChange={async (on) => {
              try {
                setStatus(await api.setAutostart(on));
              } catch (err) {
                toast.error(errorMessage(err));
              }
            }}
          />
        </Row>
      </Card>
      <Card>
        <Row
          title={t("默认邮件应用")}
          desc={status?.defaultMail ? t("已是默认：点击网页上的邮箱链接会用 CZL Mail 写信") : t("未设置：点击网页上的邮箱链接时不会打开 CZL Mail")}
        >
          <StatusDot on={!!status?.defaultMail} />
        </Row>
        <Divider />
        <Row
          title={t("默认日历应用")}
          desc={status?.defaultCalendar ? t("已是默认：双击 .ics 文件或订阅 webcal 链接会导入到日历") : t("未设置：.ics 文件不会用 CZL Mail 打开")}
        >
          <StatusDot on={!!status?.defaultCalendar} />
        </Row>
        {/* macOS 上 .eml 的默认程序在访达「显示简介」里选, 这里不判断。 */}
        {!mac && (
          <>
            <Divider />
            <Row
              title={t("打开邮件文件 (.eml)")}
              desc={status?.defaultEml ? t("已是默认：双击 .eml 文件会在 CZL Mail 里打开") : t("未设置：.eml 文件不会用 CZL Mail 打开")}
            >
              <StatusDot on={!!status?.defaultEml} />
            </Row>
          </>
        )}
        <Divider />
        <div className="flex items-center gap-3">
          <p className="text-muted-foreground flex-1 text-xs leading-relaxed">
            {mac
              ? t("把 CZL Mail 设为邮箱链接、.ics 文件与 webcal 订阅的默认打开程序。以后想改回，在「邮件」或「日历」自己的设置里选。")
              : t("Windows 不允许程序自行修改默认应用。点击右侧按钮打开系统设置，在「CZL Mail」页面把 MAILTO、.ics、WEBCAL、.eml 设为 CZL Mail。")}
          </p>
          <Button
            variant="outline"
            size="sm"
            onClick={async () => {
              try {
                await api.openDefaultAppsSettings();
                if (mac) setStatus(await api.getIntegrationStatus());
              } catch (err) {
                toast.error(errorMessage(err));
              }
            }}
          >
            {!mac && <ExternalLink className="size-4" />}
            {mac ? t("设为默认") : t("打开系统设置")}
          </Button>
        </div>
      </Card>
    </>
  );
}

function StatusDot({ on }: { on: boolean }) {
  useI18n();
  return <span className={on ? "text-success-strong text-xs font-medium" : "text-muted-foreground text-xs"}>{on ? t("已设置") : t("未设置")}</span>;
}

export function ReadingSection({ active }: { active: boolean }) {
  useI18n();
  const { settings, save } = useSettings(active);
  const ownFolders = Object.keys(useConversationFolders()).length;
  return (
    <>
      <SectionTitle title={t("阅读")} />
      <Card>
        <Row
          title={t("按会话显示")}
          desc={
            <>
              {t("同一会话的邮件在列表里合并为一行。单个文件夹可以用邮件列表上方的按钮另行切换。")}
              {ownFolders > 0 && (
                <>
                  {" "}
                  {t("单独设置的文件夹：{0}。", ownFolders)}{" "}
                  <button type="button" className="text-foreground underline underline-offset-2" onClick={clearConversationFolders}>
                    {t("全部恢复默认")}
                  </button>
                </>
              )}
            </>
          }
        >
          <Switch
            checked={settings?.conversationView ?? true}
            disabled={!settings}
            onCheckedChange={(on) => save({ conversationView: on })}
          />
        </Row>
        <Divider />
        <Row title={t("按日期分组")} desc={t("邮件列表分成今天、昨天、上周、上月等可以收起的组，搜索结果也一样")}>
          <Switch
            checked={!!settings?.listDateGroups}
            disabled={!settings}
            onCheckedChange={(on) => save({ listDateGroups: on })}
          />
        </Row>
        <Divider />
        <Row title={t("标记为已读")} desc={t("打开邮件后何时标记为已读")}>
          <OptionSelect
            value={settings?.markRead ?? "immediate"}
            disabled={!settings}
            onChange={(v) => save({ markRead: v })}
            options={[
              ["immediate", t("立即")],
              ["delay", t("停留 3 秒后")],
              ["never", t("从不（手动标记）")],
            ]}
          />
        </Row>
        <Divider />
        <Row title={t("识别邮件里的日程")} desc={t("邮件提到会议的日期与时间时，在正文上方提示加入日历；只在本机识别")}>
          <Switch
            checked={settings?.meetingSuggestions ?? true}
            disabled={!settings}
            onCheckedChange={(on) => save({ meetingSuggestions: on })}
          />
        </Row>
      </Card>
    </>
  );
}

export function ComposeSection({ active }: { active: boolean }) {
  useI18n();
  const { settings, save } = useSettings(active);
  const looks = useAccountLooks();
  const all = useAllAccounts() ?? [];
  // 只有一个个人邮箱时没得选, 不显示。
  const personal = all.filter((a) => a.isPersonal);
  const primary = primaryPersonal(all);
  const others = personal.filter((a) => a.id !== primary?.id);
  const composeDefault = settings?.defaultComposeAccount && others.some((a) => a.id === settings.defaultComposeAccount) ? settings.defaultComposeAccount : "";
  return (
    <>
      <SectionTitle title={t("写信")} desc={t("默认发件身份在「发件身份与签名」里设置。")} />
      <Card>
        {primary && others.length > 0 && (
          <>
            <Row title={t("默认写信账号")} desc={t("在「全部账号」里写新邮件时用的邮箱；在某个邮箱的文件夹里写信时用那个邮箱")}>
              <OptionSelect
                value={composeDefault}
                disabled={!settings}
                onChange={(v) => save({ defaultComposeAccount: v })}
                options={[
                  ["", t("主登录（{0}）", accountName(primary, looks))],
                  ...others.map((a) => [a.id, accountName(a, looks)] as const),
                ]}
              />
            </Row>
            <Divider />
          </>
        )}
        <Row title={t("签名前加分隔线")} desc={t("在签名前插入标准的 \"-- \" 行，收件方客户端可以识别并折叠签名")}>
          <Switch
            checked={!!settings?.signatureSeparator}
            disabled={!settings}
            onCheckedChange={(on) => save({ signatureSeparator: on })}
          />
        </Row>
        <Divider />
        <Row title={t("默认请求已读回执")} desc={t("新邮件默认勾选「请求已读回执」，对方客户端是否回执由对方决定")}>
          <Switch
            checked={!!settings?.readReceiptDefault}
            disabled={!settings}
            onCheckedChange={(on) => save({ readReceiptDefault: on })}
          />
        </Row>
        <SpellcheckLanguageRow active={active} />
        <CzechKeyboardRow />
      </Card>
      <SectionTitle title={t("发送前检查")} small />
      <Card>
        <Row title={t("主题为空时提醒")}>
          <Switch checked={!!settings?.warnEmptySubject} disabled={!settings} onCheckedChange={(on) => save({ warnEmptySubject: on })} />
        </Row>
        <Divider />
        <Row title={t("提到附件但没有添加时提醒")} desc={t("正文或主题里出现「附件」「attached」等字样时检查")}>
          <Switch
            checked={!!settings?.warnMissingAttachment}
            disabled={!settings}
            onCheckedChange={(on) => save({ warnMissingAttachment: on })}
          />
        </Row>
      </Card>
    </>
  );
}

/** 拼写检查语言 (仅 Windows): 选了语言时用 Windows 的词典自己检查, 不选时用 WebView2 自带的检查。 */
function SpellcheckLanguageRow({ active }: { active: boolean }) {
  useI18n();
  const [state, setState] = useState<SpellSettings | null>(null);
  useEffect(() => {
    if (!active) return;
    spellSettings(true).then(setState);
  }, [active]);
  if (!state?.supported) return null;
  const many = state.languages.length > 0;
  const toggle = (lang: string, on: boolean) => {
    const languages = on ? [...state.languages, lang] : state.languages.filter((l) => l !== lang);
    api.setSpellcheckLanguages(languages).then(
      () => setState({ ...state, languages }),
      (err) => toast.error(errorMessage(err)),
    );
  };
  return (
    <>
      {state.available.length > 0 && (
        <>
          <Divider />
          <Row title={t("拼写检查语言")} desc={t("用 Windows 的词典检查，一个词在任一所选语言里正确就不标；选中文字的语言可以在 AI 旁边的按钮里切换。不选时按 Windows 显示语言检查。")}>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="sm" className="max-w-56 justify-between gap-2">
                  <span className="truncate">{many ? state.languages.map(languageName).join(", ") : t("跟随 Windows 显示语言")}</span>
                  <ChevronDown className="size-3.5 shrink-0" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="max-h-80 w-64 overflow-y-auto">
                {[...state.available]
                  .sort((a, b) => Number(state.languages.includes(b)) - Number(state.languages.includes(a)) || languageName(a).localeCompare(languageName(b)))
                  .map((lang) => (
                    <DropdownMenuCheckboxItem
                      key={lang}
                      checked={state.languages.includes(lang)}
                      onCheckedChange={(on) => toggle(lang, !!on)}
                      onSelect={(e) => e.preventDefault()}
                    >
                      {languageName(lang)} <span className="text-muted-foreground ml-auto text-xs">{lang}</span>
                    </DropdownMenuCheckboxItem>
                  ))}
              </DropdownMenuContent>
            </DropdownMenu>
          </Row>
        </>
      )}
    </>
  );
}

/**
 * 写信时纠正用错布局打的字 (Ctrl+Shift+K) 按哪种捷克语布局换算; 关闭时编辑器里不出现。只存这台机器。
 * 只给可能写捷克语的人看: 捷克语界面、拼写检查选了捷克语, 或打开设置时已经开着 (本次停用后不立即消失)。
 */
function CzechKeyboardRow() {
  useI18n();
  const [layout, setLayout] = useState<CzechLayoutSetting>(() => czechLayoutSetting(getLocale()));
  const [wasOn] = useState(() => layout !== "off");
  const [czechSpell, setCzechSpell] = useState(false);
  useEffect(() => {
    const apply = (s: SpellSettings | null) => setCzechSpell(!!s?.languages.some((l) => l.split("-")[0] === "cs"));
    spellSettings().then(apply);
    return onSpellSettingsChange(apply);
  }, []);
  if (!wasOn && !czechSpell && getLocale() !== "cs") return null;
  return (
    <>
      <Divider />
      <Row title={t("捷克语键盘")} desc={t("开着英文布局打了捷克语时，用 Ctrl+Shift+K 换成捷克语；选择你用的捷克语布局")}>
        <OptionSelect
          value={layout}
          onChange={(v) => {
            const next: CzechLayoutSetting = v === "qwerty" || v === "qwertz" ? v : "off";
            setCzechLayout(next);
            setLayout(next);
          }}
          options={[
            ["off", t("不使用")],
            ["qwertz", "QWERTZ"],
            ["qwerty", "QWERTY"],
          ]}
        />
      </Row>
    </>
  );
}
