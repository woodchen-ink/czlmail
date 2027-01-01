/**
 * 从通知、链接、通讯录、搜索等处打开一封邮件时, 邮件模块该怎么摆列表 (见 mail-shell 的 openEmailIn)。
 *
 * 纯函数, 输入一律是 LocateEmail 返回之后的最新状态: 等后端定位的这段时间里账号与文件夹可能刚加载好、
 * 默认视图可能刚落定 (冷启动点通知时正是这样), 拿发起时的旧状态判断会把列表切到
 * 「这个账号 + 别的账号的文件夹」, 手机上返回就是一个空文件夹。
 */

/** 邮件模块当前的列表。unified 非空是统一视图 (全部账号), 空串时看 accountId/mailboxId。 */
export interface OpenView {
  unified: string;
  accountId: string;
  mailboxId: string;
  searching: boolean;
}

export interface OpenMailbox {
  id: string;
  kind: string;
}

/** LocateEmail 的结果; 定位失败 (离线、超时) 时为 null。 */
export interface OpenLocation {
  mailboxId: string;
  index: number;
}

export type OpenPlan =
  /** 列表就是要的那个 (或没有可去的文件夹): 只选中。 */
  | { kind: "select" }
  /** 在当前文件夹的搜索结果里: 先退出搜索, 再加载到它所在的那一页。 */
  | { kind: "exit-search"; index: number }
  /** 在当前文件夹里但还没翻到那一页: 加载到那一页再选中。 */
  | { kind: "load"; index: number }
  /** 手机: 列表停在 (或回到) 全部账号的收件箱, 直接进正文。 */
  | { kind: "home" }
  /** 换到它所在的文件夹, 加载到那一页并选中。 */
  | { kind: "switch"; accountId: string; mailboxId: string; index: number };

export function planOpenEmail(input: {
  view: OpenView;
  accountId: string;
  /** 列表里已经有这封。 */
  listed: boolean;
  /** 列表已加载的封数。 */
  loaded: number;
  location: OpenLocation | null;
  /** 该账号的文件夹; 没取到时为空数组。 */
  mailboxes: OpenMailbox[];
  /**
   * 手机上有「全部账号」且这个账号并在里面。列表与正文不同屏, 不需要让列表露出这一封;
   * 收件箱里的信 (多半是点通知打开的) 返回时落在全部账号的收件箱, 而不是被留在某个账号的文件夹里。
   */
  unifiedHome?: boolean;
}): OpenPlan {
  const { view, accountId, listed, loaded, location, mailboxes, unifiedHome } = input;
  const index = location?.index ?? 0;
  // 统一视图里已经列出这封邮件时不切走。
  if (view.unified && !view.searching && listed) return { kind: "select" };

  const target =
    (location && mailboxes.find((m) => m.id === location.mailboxId)) ?? mailboxes.find((m) => m.kind === "inbox");
  if (unifiedHome && target?.kind === "inbox") return { kind: "home" };
  const sameAccount = !view.unified && !!view.accountId && view.accountId === accountId;
  // 定位失败时留在本账号正看着的文件夹; 定位到的文件夹不在列表里时按收件箱算。
  const sameFolder = sameAccount && (!location || (target ? target.id === view.mailboxId : false));
  if (sameFolder) {
    if (view.searching) return { kind: "exit-search", index };
    if (!listed && index >= loaded) return { kind: "load", index };
    return { kind: "select" };
  }
  // 账号的文件夹都取不到: 不能把列表切成「这个账号 + 别的账号的文件夹」(空列表), 留在原处只打开邮件。
  if (!target) return { kind: "select" };
  return { kind: "switch", accountId, mailboxId: target.id, index };
}
