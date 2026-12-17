/**
 * 主窗口记下哪些草稿正开在单独的写信窗口里 (lib/popout.ts), 免得同一封草稿在写信面板里再开一份:
 * 两处同时编辑, 各自存草稿会留下两封。
 *
 * 存草稿是建新删旧, 每存一次 id 就变; 写信窗口每次存好都报一次, 这里把这封草稿用过的 id 都记着,
 * 列表还没刷新、显示的仍是旧 id 时也认得出来。
 */
export type DraftWindowMessage =
  /** 写信窗口报告它正在写哪封草稿: ids 是这封草稿用过的全部 id。 */
  | { type: "draft-window"; label: string; accountId: string; ids: string[] }
  /** 写信窗口关了 (或不再写草稿)。 */
  | { type: "draft-window-closed"; label: string };

export class DraftWindows {
  private windows = new Map<string, { accountId: string; ids: Set<string> }>();

  /** 收到窗口之间的消息时调用; 返回 true 表示是草稿窗口登记的消息。 */
  handle(message: { type: string }): boolean {
    const m = message as DraftWindowMessage;
    if (m.type === "draft-window") {
      const prev = this.windows.get(m.label);
      const ids = new Set(prev?.accountId === m.accountId ? prev.ids : []);
      for (const id of m.ids) if (id) ids.add(id);
      this.windows.set(m.label, { accountId: m.accountId, ids });
      return true;
    }
    if (m.type === "draft-window-closed") {
      this.windows.delete(m.label);
      return true;
    }
    return false;
  }

  /** 这封草稿开着的写信窗口的标签; 没有时为空串。 */
  labelOf(accountId: string, draftId: string): string {
    if (!draftId) return "";
    for (const [label, w] of this.windows) {
      if (w.accountId === accountId && w.ids.has(draftId)) return label;
    }
    return "";
  }

  /** 窗口其实已经关了 (没来得及报告) 时忘掉它。 */
  forget(label: string) {
    this.windows.delete(label);
  }
}
