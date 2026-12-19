import { CONTEXT_SEPARATOR, getLocale, translate, type Locale } from "@/lib/i18n";
import { SHORTCUT_ACTIONS, shortcutLabel } from "@/lib/shortcuts";

import type { Section } from "@/components/settings/settings-shell";
// 由 build-search-index.cjs 生成, 不进仓库。
import generated from "@/components/settings/search-index.generated.json";

/**
 * 设置页搜索的索引: 每项是页面上一行设置的标题与说明 (源文字, 显示时再翻译)。
 * 分区组件里 <Row>/<SectionTitle> 的标题与说明由 build-search-index.cjs 从源码生成 (pnpm dev / build 前运行),
 * 新加一行设置不用登记; 这里只写生成不出来的 (EXTRA)。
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
  /** 只在 Android 出现的设置。 */
  android?: boolean;
};

const e = (section: Section, title: string, ...desc: string[]): SettingsEntry => ({ section, title, desc });

/**
 * 生成不出来的部分, 与生成的条目同分区同标题时并进去 (说明合并, anchor / desktop 以这里为准), 否则是另外一项:
 * 不是 <Row> 的设置 (表单字段、按钮、卡片标题), 仅桌面端或仅 Android 的行, 以及想让人搜到的选项名。
 */
const EXTRA: readonly SettingsEntry[] = [
  { ...e("account", "删除本机数据"), desktop: true },
  { ...e("account", "删除所有数据并退出"), desktop: true },
  { ...e("appearance", "侧边面板"), desktop: true },
  e("appearance", "界面主题", "跟随系统", "亮色", "暗色"),
  e("account", "同步附加登录"),
  e("account", "添加登录", "同时使用另一台 JMAP 服务器或同一台服务器上的另一个用户。各个登录的邮件都会出现在「全部账号」里。"),
  e("shortcuts", "恢复默认键位"),
  e("ai", "接口地址"),
  e("ai", "模型名称"),
  e("ai", "翻译语言"),
  e("ai", "测试连接"),
  e("identities", "编辑签名"),
  { ...e("identities", "数字签名 (S/MIME)", "签名证书", "导入证书 (.p12 / .pfx)", "写信时默认签名"), anchor: "数字签名" },
  e("smartFolders", "「未读」包含的文件夹", "除已发送、草稿、垃圾邮件与已删除外的全部文件夹（默认）", "已调整：去掉 {0} 个、加入 {1} 个文件夹"),
  e("vacation", "开始日期（可选）"),
  e("vacation", "结束日期（可选）"),
  e("vacation", "回复内容"),
  { ...e("privacy", "内容与发件人"), anchor: "隐私与安全" },
  e("about", "检查更新"),
  { ...e("calendars", "同步到系统日历"), android: true },
  { ...e("addressbooks", "同步到系统通讯录"), android: true },
];

function merged(): readonly SettingsEntry[] {
  const list = (generated as SettingsEntry[]).map((item) => ({ ...item }));
  for (const extra of EXTRA) {
    const same = list.find((item) => item.section === extra.section && item.title === extra.title);
    if (!same) {
      list.push({ ...extra });
      continue;
    }
    same.desc = [...new Set([...(same.desc ?? []), ...(extra.desc ?? [])])];
    if (extra.anchor) same.anchor = extra.anchor;
    if (extra.desktop) same.desktop = true;
    if (extra.android) same.android = true;
  }
  // 另外加的项排回自己的分区里, 结果同分时按设置页里的先后列出。
  const sections = [...new Set(list.map((item) => item.section))];
  return list.sort((a, b) => sections.indexOf(a.section) - sections.indexOf(b.section));
}

export const SETTINGS_INDEX: readonly SettingsEntry[] = merged();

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

function prepare(locale: Locale, native: boolean, android: boolean): Prepared[] {
  const languages = [...new Set<Locale>([locale, "en", "zh-CN"])];
  // 说明里的 {0} 占位与引号不参与匹配。
  const clean = (s: string) => s.replace(/\{\d+\}/g, " ");
  const fixed = SETTINGS_INDEX.filter((item) => !(native && item.desktop) && !(item.android && !android)).map((item, i): Prepared => {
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
export function searchSettings(query: string, visible: ReadonlySet<Section>, native: boolean, android = false): SettingsHit[] {
  const words = foldText(query).split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  const whole = words.join(" ");
  const scored: { hit: SettingsHit; rank: number; order: number }[] = [];
  prepare(getLocale(), native, android).forEach((p, order) => {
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
