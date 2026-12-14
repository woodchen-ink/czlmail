// Closed local reading surface. It never installs window.go or window.runtime.
type Method = "OfflineFixtureStatus" | "ListAccounts" | "ListMailboxes" |
  "ListUnified" | "ListEmails" | "GetOfflineEmail" | "ThreadEmails" | "SearchCurrent" |
  "ListOfflineSavedFolders" | "ListOfflineSavedMessages" | "PageOfflineSaved";
type SearchTarget = { kind: "inbox" } | { kind: "unified"; view: UnifiedView } | {kind: "saved"; id: string } |
  { kind: "folder"; accountId: string; mailboxId: string };
type SearchArgs = { target: SearchTarget; query: string };
type SavedPageArgs = { id: string; query: string; offset: number };
export type Invoke = (command: "mail_preview", envelope: {
  request: { method: Method; args: readonly unknown[] | SearchArgs | SavedPageArgs };
}) => Promise<unknown>;
export type Key = { accountId: string; id: string };
export type Folder = { accountId: string; id: string };
export type Header = Key & {
  subject: string; preview: string; threadId: string; receivedAt: string; isUnread?: boolean;
};
type Attachment = { name: string; mime: string; sizeBytes: string };
export type Detail = Omit<Header, "receivedAt"> & {
  sender: string; bodyFetched: boolean; bodyText: string; attachments: Attachment[];
};
export type Account = { id: string; name: string };
export type MailboxRow = { id: string; label: string; depth: number; count: number; countKind: "drafts" | "unread" };
type Mailbox = {
  id: string; parentId: string; name: string; kind: string; totalEmails: number; unreadEmails: number;
};
// Match the legacy role priority and Simplified Chinese names in this
// isolated Chinese page. Do not import the legacy tree's live actions.
const ROLES = ["inbox", "drafts", "scheduled", "sent", "archive", "junk", "trash"] as const;
const LABELS = ["收件箱", "草稿", "已计划", "已发送", "归档", "垃圾邮件", "已删除"] as const;
const legacyNames = new Intl.Collator("zh-CN");

function mailbox(value: unknown): Mailbox {
  if (!value || typeof value !== "object") throw new Error("1003 invalid offline folder");
  const v = value as Partial<Mailbox>;
  const { id, parentId, name, kind, totalEmails, unreadEmails } = v;
  if (typeof id !== "string" || !id.trim() || typeof parentId !== "string" ||
      typeof name !== "string" || typeof kind !== "string" ||
      typeof totalEmails !== "number" || !Number.isSafeInteger(totalEmails) || totalEmails < 0 ||
      typeof unreadEmails !== "number" || !Number.isSafeInteger(unreadEmails) || unreadEmails < 0) {
    throw new Error("1003 invalid offline folder");
  }
  return { id, parentId, name, kind, totalEmails, unreadEmails };
}

export function orderOfflineMailboxes(value: unknown): MailboxRow[] {
  const nodes = new Map<string, Mailbox>();
  for (const raw of list<unknown>(value)) {
    const item = mailbox(raw);
    if (nodes.has(item.id)) throw new Error("1003 duplicate offline folder");
    nodes.set(item.id, item);
  }
  const byParent = new Map<string, Mailbox[]>();
  for (const item of nodes.values()) {
    // As in the legacy tree, a missing/unsubscribed parent promotes the child.
    const parent = nodes.has(item.parentId) ? item.parentId : "";
    let siblings = byParent.get(parent);
    if (!siblings) byParent.set(parent, siblings = []);
    siblings.push(item);
  }
  const order = (kind: string) => {
    const index = ROLES.findIndex(role => role === kind);
    return index < 0 ? ROLES.length : index;
  };
  for (const siblings of byParent.values()) {
    siblings.sort((a, b) => order(a.kind) - order(b.kind) || legacyNames.compare(a.name, b.name));
  }
  const rows: MailboxRow[] = [];
  const pending = [...(byParent.get("") ?? [])].reverse().map(item => ({item, depth:0}));
  // Iterative traversal. Parent cycles have no root and are not rendered,
  // preventing corrupt snapshots from manufacturing a navigable hierarchy.
  while (pending.length) {
    const {item, depth} = pending.pop()!;
    const drafts = item.kind === "drafts";
    rows.push({
      id: item.id, depth, label: LABELS[order(item.kind)] ?? item.name,
      count: drafts ? item.totalEmails : item.unreadEmails, countKind: drafts ? "drafts" : "unread",
    });
    const children = byParent.get(item.id) ?? [];
    for (let i = children.length - 1; i >= 0; i--) pending.push({item: children[i], depth: depth + 1});
  }
  return rows;
}

export const UNIFIED_VIEWS = ["inbox", "unread", "drafts", "scheduled", "sent", "archive", "junk", "trash"] as const;
export type UnifiedView = (typeof UNIFIED_VIEWS)[number];
export function unifiedLabel(view: UnifiedView): string {
  return view === "unread" ? "未读" : LABELS[ROLES.findIndex(role => role === view)] ?? view;
}
export type SavedFolder = { id: string; name: string };
export type Destination = { type: "folder"; folder: Folder } | { type: "unified"; view: UnifiedView } |
  { type: "saved"; saved: SavedFolder };

const savedId = /^[0-9a-f]{16}$/;

export const PAGE = 25;

export type Position = {offset:number; anchor:Key | null};
const MAX_LOCATIONS = 96;
const emptyPosition = (): Position => ({offset:0,anchor:null});

function locationKey(destination: Destination): string {
  switch (destination.type) {
    case "unified": return JSON.stringify(["view", destination.view]);
    case "folder": return JSON.stringify(["folder", destination.folder.accountId, destination.folder.id]);
    case "saved": return JSON.stringify(["saved", destination.saved.id]);
  }
}

// Lives only in a mounted offline document. Never hold message text, query
// strings, cached summaries, or provider handles; reselect from a fresh page.
export function createOfflineNavigation() {
  const places = new Map<string, Position>();
  return {
    position(destination: Destination): Position {
      return places.get(locationKey(destination)) ?? emptyPosition();
    },
    remember(destination: Destination, offset: number, anchor: Key | null) {
      const key = locationKey(destination);
      places.delete(key);
      places.set(key, {offset, anchor: anchor ? {accountId: anchor.accountId, id: anchor.id} : null});
      if (places.size > MAX_LOCATIONS) {
        const first = places.keys().next().value;
        if (first !== undefined) places.delete(first);
      }
    },
  };
}
const MAX_OFFSET = 10_000;

function list<T>(value: unknown): T[] {
  if (value === null) return [];
  if (!Array.isArray(value)) throw new Error("1003 invalid offline list");
  return value as T[];
}

export function createOfflineReader(invoke: Invoke) {
  let phase: "cold" | "ready" | "closed" = "cold";
  let handshake: Promise<void> | undefined;
  const unavailable = () => new Error("1001 isolated fixture unavailable");
  function assertActive() {
    if (phase === "closed") throw unavailable();
  }

  async function send(method: Method, args: readonly unknown[] | SearchArgs | SavedPageArgs) {
    if (phase !== "ready") throw unavailable();
    const reply = await invoke("mail_preview", { request: { method, args } });
    assertActive();
    return reply;
  }
  const call = (method: Exclude<Method, "SearchCurrent" | "PageOfflineSaved">, ...args: unknown[]) => send(method, args);

  return {
    async ready() {
      assertActive();
      handshake ??= Promise.resolve().then(async () => {
        assertActive();
        const status = await invoke("mail_preview", {
          request: { method: "OfflineFixtureStatus", args: [] },
        });
        assertActive();
        if (!status || typeof status !== "object" || !("mode" in status) ||
            status.mode !== "synthetic-read-only") throw unavailable();
        phase = "ready";
      });
      return handshake;
    },
    close() {
      phase = "closed";
      handshake = undefined;
    },
    async accounts() {
      return list<Account>(await call("ListAccounts"));
    },
    async mailboxes(account: string) {
      return orderOfflineMailboxes(await call("ListMailboxes", account));
    },
    async page(folder: Folder | null, offset: number, view: UnifiedView = "inbox") {
      if (!UNIFIED_VIEWS.includes(view)) throw new Error("1003 invalid unified view");
      if (!Number.isSafeInteger(offset) || offset < 0 || offset > MAX_OFFSET || offset % PAGE !== 0) {
        throw new Error("1003 invalid page");
      }
      const rows = list<Header>(await (folder
        ? call("ListEmails", folder.accountId, folder.id, PAGE + 1, offset)
        : call("ListUnified", view, PAGE + 1, offset)));
      if (folder && rows.some((row) => row.accountId !== folder.accountId)) {
        throw new Error("1003 mismatched mailbox account");
      }
      return { rows: rows.slice(0, PAGE), more: rows.length > PAGE && offset + PAGE <= MAX_OFFSET };
    },
    async search(folder: Folder | null, query: string, view: UnifiedView = "inbox") {
      if (!UNIFIED_VIEWS.includes(view)) throw new Error("1003 invalid unified view");
      const text = query.trim();
      if (!text || [...text].length > 128) throw new Error("1003 invalid search");
      const target: SearchTarget = folder
        ? {kind: "folder", accountId: folder.accountId, mailboxId: folder.id}
        : view === "inbox" ? {kind: "inbox"} : {kind: "unified", view};
      const rows = list<Header>(await send("SearchCurrent", {target, query: text}));
      if (folder && rows.some((row) => row.accountId !== folder.accountId)) {
        throw new Error("1003 mismatched mailbox account");
      }
      return { rows: rows.slice(0, PAGE), limited: rows.length > PAGE };
    },
    async savedFolders() {
      const rows = list<unknown>(await call("ListOfflineSavedFolders"));
      if (rows.length > 512) throw new Error("1003 invalid saved folder list");
      const ids = new Set<string>();
      return rows.map((row) => {
        if (!row || typeof row !== "object") throw new Error("1003 invalid saved folder");
        const {id, name} = row as Partial<SavedFolder>;
        if (typeof id !== "string" || !savedId.test(id) || ids.has(id) ||
            typeof name !== "string" || !name || [...name].length > 64) {
          throw new Error("1003 invalid saved folder");
        }
        ids.add(id);
        return {id, name};
      });
    },
    async savedMessages(id: string, query: string) {
      if (!savedId.test(id)) throw new Error("1003 invalid saved folder");
      const text = query.trim();
      if ([...text].length > 128) throw new Error("1003 invalid search");
      const rows = list<Header>(await (text
        ? send("SearchCurrent", {target:{kind:"saved",id},query:text})
        : call("ListOfflineSavedMessages", id)));
      return {rows: rows.slice(0, PAGE), limited: rows.length > PAGE};
    },
    async savedPage(id: string, query: string, offset: number) {
      const text = query.trim();
      if (!savedId.test(id) || [...text].length > 128 || !Number.isSafeInteger(offset) ||
          offset < 0 || offset >= 200 || offset % PAGE !== 0) {
        throw new Error("1003 invalid saved folder page");
      }
      const response = await send("PageOfflineSaved", {id, query:text, offset});
      const value = response as {rows?: unknown; more?: unknown; capped?: unknown} | null;
      if (!value || !Array.isArray(value.rows) || value.rows.length > PAGE ||
          typeof value.more !== "boolean" || typeof value.capped !== "boolean" ||
          value.more && offset + PAGE >= 200 || value.capped && offset + PAGE !== 200) {
        throw new Error("1003 invalid saved folder page");
      }
      return {rows: list<Header>(value.rows), more:value.more, limited:value.capped};
    },
    async detail(key: Header) {
      const value = await call("GetOfflineEmail", key.accountId, key.id) as Detail | null;
      if (!value || value.accountId !== key.accountId || value.id !== key.id) {
        throw new Error("1007 record not found");
      }
      if (value.threadId !== key.threadId || !Array.isArray(value.attachments) ||
          typeof value.bodyFetched !== "boolean" || typeof value.bodyText !== "string" ||
          typeof value.sender !== "string") throw new Error("1003 invalid offline detail");
      const attachments = value.attachments.map((a) => {
        if (!a || typeof a.name !== "string" || typeof a.mime !== "string" ||
            typeof a.sizeBytes !== "string" || !/^-?\d{1,19}$/.test(a.sizeBytes))
          throw new Error("1003 invalid attachment");
        return { name: a.name, mime: a.mime, sizeBytes: a.sizeBytes };
      });
      return {
        accountId: value.accountId, id: value.id, threadId: value.threadId,
        subject: String(value.subject ?? ""), preview: String(value.preview ?? ""),
        sender: value.sender, attachments: value.bodyFetched ? attachments : [],
        bodyFetched: value.bodyFetched, bodyText: value.bodyFetched ? value.bodyText : "",
      } satisfies Detail;
    },
    async thread(detail: Detail) {
      if (phase !== "ready") throw unavailable();
      if (!detail.threadId) return [];
      const rows = list<Header>(await call("ThreadEmails", detail.accountId, detail.id));
      return rows.filter((row) => row.accountId === detail.accountId && row.threadId === detail.threadId);
    },
  };
}
