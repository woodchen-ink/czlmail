import { t } from "@/lib/i18n";

/** 姓名的各部分 (联系人表单里的字段)。 */
export interface NameParts {
  prefix?: string;
  given?: string;
  middle?: string;
  surname?: string;
  suffix?: string;
}

/** 含中日韩文字 (汉字、假名、谚文); 表情符号等别的高位字符不算。与内核 pim/contact.rs 的 is_cjk 同一组区间。 */
const isCjk = (s: string) =>
  [...s].some((c) => {
    const p = c.codePointAt(0) ?? 0;
    return (
      (p >= 0x2e80 && p <= 0x9fff) ||
      (p >= 0xac00 && p <= 0xd7af) ||
      (p >= 0xf900 && p <= 0xfaff) ||
      (p >= 0xff66 && p <= 0xff9f) ||
      (p >= 0x20000 && p <= 0x323af)
    );
  });

/**
 * 按设置组合显示的姓名, 与内核 (pim/contact_name.rs 的 NameParts::compose) 一致:
 * 中文姓名姓在前且不加空格; 其余称谓在最前、后缀在最后, 中间按名 姓或姓 名。
 */
export function composeName(p: NameParts, surnameFirst: boolean): string {
  const v = (s?: string) => (s ?? "").trim();
  if (!v(p.given) && !v(p.surname)) return "";
  const cjk = [p.prefix, p.surname, p.middle, p.given, p.suffix].map(v);
  if (cjk.some(isCjk)) return cjk.join("");
  const order = surnameFirst ? [p.prefix, p.surname, p.given, p.middle, p.suffix] : [p.prefix, p.given, p.middle, p.surname, p.suffix];
  return order.map(v).filter(Boolean).join(" ");
}

/** 相关的人的关系种类 (RFC 9553 relation), 与内核 contacts_form.rs 的 RELATIONS 同序; 空为未注明。 */
export const getRelationKinds = (): [string, string][] => [
  ["", t("其它关系")],
  ["spouse", t("配偶")],
  ["sweetheart", t("伴侣")],
  ["child", t("子女")],
  ["parent", t("父母")],
  ["sibling", t("兄弟姐妹")],
  ["kin", t("亲属")],
  ["friend", t("朋友")],
  ["colleague", t("同行")],
  ["co-worker", t("同事")],
  ["agent", t("助理")],
  ["emergency", t("紧急联系人")],
];

/** 关系种类的名称; 不认识的 (别的客户端写的) 原样显示。 */
export function relationLabel(kind: string): string {
  return getRelationKinds().find(([k]) => k === kind)?.[1] ?? kind;
}

/** 首选语言的候选 (BCP 47), 界面上按当前语言显示名称。卡片上别的语言另外补进列表。 */
export const CONTACT_LANGUAGES = ["cs", "sk", "en", "de", "pl", "hu", "fr", "it", "es", "pt", "nl", "ru", "uk", "zh", "ja", "ko"];

/** 「更多信息」里属性的名称 (内核 contacts_extra.rs 给的属性名); 不认识的 (别的客户端或服务器自己的属性) 原样显示。 */
export function extraLabel(name: string): string {
  const labels: Record<string, string> = {
    "name.sortAs": t("排序用的姓名"),
    nicknames: t("其它昵称"),
    notes: t("其它备注"),
    organizations: t("其它组织"),
    titles: t("其它职位"),
    media: t("其它媒体"),
    calendars: t("日历地址"),
    schedulingAddresses: t("日程邀请地址"),
    cryptoKeys: t("加密密钥"),
    directories: t("目录服务"),
    language: t("卡片语言"),
    localizations: t("其它语言的写法"),
    "speakToAs.grammaticalGender": t("语法性别"),
    "speakToAs.pronouns": t("代词"),
    vCardProps: t("vCard 属性"),
  };
  return labels[name] ?? name;
}
