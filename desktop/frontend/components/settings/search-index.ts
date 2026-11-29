import { CONTEXT_SEPARATOR, getLocale, translate, type Locale } from "@/lib/i18n";
import { SHORTCUT_ACTIONS, shortcutLabel } from "@/lib/shortcuts";

import type { Section } from "@/components/settings/settings-shell";

/**
 * 设置页搜索的索引: 每项是页面上一行设置的标题与说明 (源文字, 显示时再翻译)。
 * 分区组件里 <Row>/<SectionTitle> 的标题与说明都要列在这里, search-index.test.cjs 会对照源码检查。
 * 搜索同时匹配当前界面语言、英文与中文原文, 用别的语言记住的选项名也能找到。
 */
export type SettingsEntry = {
  section: Section;
  /** 标题的源文字。 */
  title: string;
  /** 标题用 tContext 时的语境。 */
  context?: string;
  /** 说明的源文字; 说明随状态变化时列出所有写法。 */
  desc?: readonly string[];
  /** 页面上用来定位这一项的文字, 默认就是标题 (例如按钮文字与搜索里的名字不同时)。 */
  anchor?: string;
  /** 只在桌面端出现的设置。 */
  desktop?: boolean;
};

const e = (section: Section, title: string, ...desc: string[]): SettingsEntry => ({ section, title, desc });

export const SETTINGS_INDEX: readonly SettingsEntry[] = [
  // 账户
  e("account", "账户"),
  e("account", "同步附加登录"),
  e("account", "添加登录", "同时使用另一台 JMAP 服务器或同一台服务器上的另一个用户。各个登录的邮件都会出现在「全部账号」里。"),
  e(
    "account",
    "可访问的邮箱",
    "由服务器按你的权限共享，在邮件侧栏的「共享」下显示，新共享的邮箱会自动出现。开关决定是否并入「全部账号」；关闭后仍可在「共享」下单独查看，统一搜索照常包含它。",
    "圆点与名称是你给邮箱挑的颜色和起的名字，用在侧栏与「全部账号」里，经个人网盘同步到你的其它设备。",
    "拖动左边的手柄调整顺序，侧栏与「全部账号」按这个顺序显示。",
  ),
  e("account", "本机缓存"),
  e("account", "图片缓存", "邮件里的远程图片与内嵌图片，再次打开邮件时不重新下载。上限 500 MB，超出后自动删除最久没看的。当前占用 {0}。"),
  { ...e("account", "删除本机数据"), desktop: true },
  {
    ...e(
      "account",
      "删除所有数据并退出",
      "删除本机的邮件缓存、设置、日志、已下载的附件，以及系统钥匙串里的登录凭据与 AI 密钥，并取消开机自启和默认应用登记。服务器上的邮件、日历、联系人不受影响。",
    ),
    desktop: true,
  },
  // 外观
  e("appearance", "外观"),
  e("appearance", "语言", "选择界面语言，立即生效并保存在此设备"),
  e("appearance", "界面主题", "跟随系统时，Windows 切换深浅色后界面会同步变化", "跟随系统", "亮色", "暗色"),
  e("appearance", "邮件正文始终亮色", "多数营销与通知邮件按白底设计，暗色主题下也用白色纸面显示正文"),
  e("appearance", "显示发件人头像", "头像由本程序代理获取（Gravatar、发件方网站图标），发件方看不到你的 IP；关闭后显示首字母"),
  // 通知
  e("notifications", "通知", "使用系统通知。程序在前台或刚切到后台时同步到的新邮件会弹出通知。", "使用系统通知中心。关闭主窗口后程序驻留托盘，仍会收到通知。"),
  e("notifications", "新邮件通知", "只通知收件箱里的来信；自己发出的邮件（任一发件身份）不通知。点击通知直接打开这封邮件"),
  e("notifications", "日程提醒", "按日程上设置的提醒时间通知；在服务器上设置的提醒与其它设备一致"),
  e("notifications", "任务到期提醒", "未完成的任务到截止时间时通知，全天任务在当天早上 9 点；任务自带提醒时按它的时间"),
  e("notifications", "按邮箱设置", "共享邮箱来信多时可以单独关闭，邮件照常同步，只是不弹通知。"),
  // 默认应用与启动
  e("integration", "默认应用与启动"),
  e("integration", "开机自动启动", "登录系统后在后台启动并驻留{0}，新邮件和日程提醒能及时送达", "托盘", "菜单栏"),
  e("integration", "默认邮件应用", "已是默认：点击网页上的邮箱链接会用 CZL Mail 写信", "未设置：点击网页上的邮箱链接时不会打开 CZL Mail"),
  e("integration", "默认日历应用", "已是默认：双击 .ics 文件或订阅 webcal 链接会导入到日历", "未设置：.ics 文件不会用 CZL Mail 打开"),
  e("integration", "打开邮件文件 (.eml)", "已是默认：双击 .eml 文件会在 CZL Mail 里打开", "未设置：.eml 文件不会用 CZL Mail 打开"),
  // 阅读
  e("reading", "阅读"),
  e("reading", "标记为已读", "打开邮件后何时标记为已读"),
  // 写信
  e("compose", "写信", "默认发件身份在「发件身份与签名」里设置。"),
  e("compose", "默认写信账号", "在「全部账号」里写新邮件时用的邮箱；在某个邮箱的文件夹里写信时用那个邮箱"),
  e("compose", "签名前加分隔线", "在签名前插入标准的 \"-- \" 行，收件方客户端可以识别并折叠签名"),
  e("compose", "默认请求已读回执", "新邮件默认勾选「请求已读回执」，对方客户端是否回执由对方决定"),
  e(
    "compose",
    "拼写检查语言",
    "用 Windows 的词典检查，一个词在任一所选语言里正确就不标；选中文字的语言可以在 AI 旁边的按钮里切换。不选时按 Windows 显示语言检查。",
  ),
  e("compose", "捷克语键盘", "开着英文布局打了捷克语时，用 Ctrl+Shift+K 换成捷克语；选择你用的捷克语布局"),
  e("compose", "发送前检查"),
  e("compose", "主题为空时提醒"),
  e("compose", "提到附件但没有添加时提醒", "正文或主题里出现「附件」「attached」等字样时检查"),
  // 键盘快捷键 (各个动作的名字见 shortcutEntries)
  e("shortcuts", "键盘快捷键", "邮件模块里的快捷键，只在这台设备上生效。点「添加」后按下想用的键；一个键只能用于一个动作。"),
  e("shortcuts", "恢复默认键位"),
  // 笔记
  e("notes", "笔记", "本机 Markdown 笔记与附件管理，后台同步到账号的文件存储。"),
  e("notes", "启用笔记", "默认开启。关闭后隐藏入口并暂停笔记同步，保留全部本地和远端文件。此开关只影响当前设备。"),
  e("notes", "允许 MCP 读取笔记", "需要同时开启 MCP 服务。关闭笔记工具不会撤销通用网盘工具原有的文件访问权限。"),
  e("notes", "允许 MCP 修改笔记", "允许 AI 新建、编辑、导入和软删除笔记。默认关闭，所有更新仍需版本校验。"),
  e(
    "notes",
    "日记",
    "笔记页「今日日记」一键打开当天日记，没有就按模板新建。位置和文件名支持 YYYY、MM、DD、dddd（星期）等日期写法，与 Obsidian 相同；这些设置会同步到其他设备。",
  ),
  e("notes", "日记目录", "例如 dailynote/YYYY/MM；填 / 放在笔记根目录，留空用默认目录。"),
  e("notes", "日记文件名", "例如 YYYY-MM-DD-dddd 得到 2025-03-21-星期五。"),
  e("notes", "日记模板", "笔记库里一篇笔记的路径，例如 模板/日记.md；留空用内置模板。模板可用 {{date}}、{{time}}、{{title}}、{{date:YYYY年M月D日}}。"),
  e("notes", "导入笔记", "从本机文件夹导入 Markdown 和附件，保留目录结构。"),
  e("notes", "导出笔记库", "导出全部笔记和附件为普通文件，可用于备份或迁移。"),
  // AI 助手
  e(
    "ai",
    "AI 助手",
    "接入兼容 OpenAI Responses API 的模型服务后，可以翻译邮件、润色和翻译草稿、按你的意图起草回复。邮件内容只发送到你配置的服务。这些设置（含 API Key）与 MCP 开关保存在网盘的「CZL Mail」文件夹里，自动同步到你的其它设备。",
    "接入兼容 OpenAI Responses API 的模型服务后，可以翻译邮件、润色和翻译草稿、按你的意图起草回复。邮件内容只发送到你配置的服务。主登录的服务器没有文件存储，这些设置只保存在本机。",
  ),
  e("ai", "启用 AI 功能", "已就绪：阅读邮件与写信时会显示 AI 按钮", "填好接口信息并启用后，才会显示 AI 相关按钮"),
  e("ai", "接口地址"),
  e("ai", "模型名称"),
  e("ai", "翻译语言"),
  e("ai", "思考档位", "auto 不带这个参数，由模型自己决定；none 要求完全不思考，模型关不掉时自动改为不带。档位用接口原词。"),
  e("ai", "测试连接"),
  // 发件身份与签名
  e(
    "identities",
    "发件身份与签名",
    "发件身份由服务器管理员配置。签名保存在服务器的发件身份上，写信时按所选发件人自动附上，与 Bulwark 网页端共用。",
  ),
  e("identities", "编辑签名"),
  { ...e("identities", "数字签名 (S/MIME)", "签名证书", "导入证书 (.p12 / .pfx)", "写信时默认签名"), anchor: "数字签名" },
  // 自动回复
  e("vacation", "自动回复", "休假或外出时自动回复来信。由服务器执行，关机时也会生效；同一发件人在一段时间内只回复一次。"),
  e("vacation", "开启自动回复"),
  e("vacation", "开始日期（可选）"),
  e("vacation", "结束日期（可选）"),
  e("vacation", "回复内容"),
  // 过滤规则
  e("filters", "过滤规则", "由服务器在收信时执行（Sieve），关机时也生效。规则按顺序匹配，与 Bulwark 网页端共用同一套规则。"),
  // 邮件模板
  e(
    "templates",
    "邮件模板",
    "写信时从模板开始，可以使用 {{占位符}}。模板保存在网盘的「CZL Mail」文件夹里，自动同步到你的其它设备。",
    "写信时从模板开始，可以使用 {{占位符}}。主登录的服务器没有文件存储，模板只保存在本机。",
  ),
  // 文件夹
  { ...e("folders", "文件夹", "系统文件夹（收件箱、已发送等）不能改名或删除。也可以在邮件侧栏里右键文件夹管理。"), context: "heading" },
  // 标签
  e("tags", "标签", "标签存在服务器上的邮件里，其它邮件客户端也能看到；名称与颜色只在本程序里显示，并通过个人网盘同步到你的其它设备。"),
  e("tags", "邮件上未命名的标签", "其它客户端打的标签。起个名字、挑个颜色后，在列表里显示得更清楚。"),
  e("tags", "待办旗标"),
  e(
    "tags",
    "用旗标标记待办",
    "同 Outlook：点旗标标记为待办，再点一下标记为已完成，清除旗标在右键菜单里。其它客户端里待办显示为旗标或星标。关闭时显示为星标。",
  ),
  // 筛选文件夹
  e(
    "smartFolders",
    "筛选文件夹",
    "按条件（未读、待办旗标、标签、附件、发件人、账号）汇总各账号的邮件，显示在邮件侧栏「全部账号」的「未读」下面，并通过个人网盘同步到你的其它设备。",
  ),
  // 定时发送
  { ...e("scheduled", "定时发送", "等待发出的邮件保存在服务器上，关机也会按时发送。取消后邮件回到草稿。"), context: "heading" },
  // 内容与发件人
  { ...e("privacy", "内容与发件人"), anchor: "隐私与安全" },
  e("privacy", "隐私与安全", "远程图片默认全部拦截：加载图片会让发件人知道你何时、在哪打开了邮件。"),
  e("privacy", "信任通讯录里的联系人", "来自通讯录联系人的邮件自动加载图片"),
  e(
    "privacy",
    "信任的发件人",
    "这些地址的邮件会直接加载图片。名单保存在服务器的「Trusted Senders」通讯录里，与 Bulwark 网页端及其它设备共用。",
    "这些地址的邮件会直接加载图片。主登录的服务器没有通讯录，名单只保存在本机。",
  ),
  // 日历与通讯录
  e("calendars", "日历", "日历保存在服务器上，与 Bulwark、手机上的 CalDAV 客户端同步。在日历侧栏里右键日历也能管理。"),
  e("addressbooks", "通讯录", "「信任的发件人」由程序自动维护，用于放行远程图片，不能在这里删除。"),
  // 关于与更新
  e("about", "关于与更新"),
  e("about", "检查更新"),
  e("about", "更新日志", "每个版本新增了什么、修了什么"),
  e("about", "开源项目", "源代码、发布记录与问题反馈（AGPL-3.0）"),
  e("about", "反馈与交流", "使用中遇到问题或有建议，欢迎到论坛的反馈帖留言"),
];

/** 某种语言里的写法; 有语境写法时用它, 与 tContext 一致。 */
function inLocale(locale: Locale, source: string, context?: string): string {
  if (context) {
    const key = `${source}${CONTEXT_SEPARATOR}${context}`;
    const text = translate(locale, key);
    if (text !== key) return text;
  }
  return translate(locale, source);
}

/** 小写并去掉变音符号: 搜「upozorneni」也能找到「Upozornění」。 */
export function foldText(text: string): string {
  return text.toLocaleLowerCase().normalize("NFD").replace(/\p{M}/gu, "");
}

export type SettingsHit = {
  key: string;
  section: Section;
  /** 当前界面语言的标题。 */
  title: string;
  /** 只因说明匹配时给出说明, 结果里显示一行让人知道为什么命中。 */
  desc?: string;
  /** 跳过去后在页面上找这段文字定位。 */
  anchor: string;
};

type Prepared = SettingsHit & { titles: string; texts: string; ownTitle: string; ownDescs: string[] };

function prepare(locale: Locale, native: boolean): Prepared[] {
  const languages = [...new Set<Locale>([locale, "en", "zh-CN"])];
  // 说明里的 {0} 占位与引号不参与匹配。
  const clean = (s: string) => s.replace(/\{\d+\}/g, " ");
  const fixed = SETTINGS_INDEX.filter((item) => !(native && item.desktop)).map((item, i): Prepared => {
    const title = inLocale(locale, item.title, item.context);
    const titles = languages.map((l) => inLocale(l, item.title, item.context));
    const descs = languages.flatMap((l) => (item.desc ?? []).map((d) => clean(translate(l, d))));
    return {
      key: `i${i}`,
      section: item.section,
      title,
      // 结果里显示的说明: 占位处写成省略号, 不留空洞。
      ownDescs: (item.desc ?? []).map((d) => translate(locale, d).replace(/\{\d+\}/g, "…")),
      anchor: inLocale(locale, item.anchor ?? item.title, item.anchor ? undefined : item.context),
      ownTitle: foldText(title),
      titles: foldText(titles.join("\n")),
      texts: foldText([...titles, ...descs].join("\n")),
    };
  });
  // 快捷键动作的名字由 shortcutLabel 给出, 只有当前语言的写法。
  const shortcuts = SHORTCUT_ACTIONS.map((action): Prepared => {
    const title = shortcutLabel(action);
    const folded = foldText(title);
    return { key: `k:${action}`, section: "shortcuts", title, anchor: title, ownTitle: folded, titles: folded, texts: folded, ownDescs: [] };
  });
  return [...fixed, ...shortcuts];
}

/**
 * 按空格分词, 每个词都要出现在标题或说明里 (任一语言, 不分大小写与变音符号)。
 * 当前语言标题以查询开头的排最前, 其次是标题里含有, 再其次是别的语言的标题, 最后是只有说明匹配的。
 */
export function searchSettings(query: string, visible: ReadonlySet<Section>, native: boolean): SettingsHit[] {
  const words = foldText(query).split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  const whole = words.join(" ");
  const scored: { hit: SettingsHit; rank: number; order: number }[] = [];
  prepare(getLocale(), native).forEach((p, order) => {
    if (!visible.has(p.section) || !words.every((w) => p.texts.includes(w))) return;
    const rank = p.ownTitle.startsWith(whole)
      ? 0
      : words.every((w) => p.ownTitle.includes(w))
        ? 1
        : words.every((w) => p.titles.includes(w))
          ? 2
          : 3;
    const { key, section, title, anchor } = p;
    // 只因说明命中时, 显示当前语言里命中的那种说明 (没有就是第一种)。
    const desc = rank === 3 ? (p.ownDescs.find((d) => words.every((w) => foldText(d).includes(w))) ?? p.ownDescs[0]) : undefined;
    scored.push({ hit: { key, section, title, anchor, desc }, rank, order });
  });
  return scored.sort((a, b) => a.rank - b.rank || a.order - b.order).map((s) => s.hit);
}
