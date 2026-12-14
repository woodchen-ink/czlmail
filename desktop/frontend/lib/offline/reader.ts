// Closed local reading surface. It never installs window.go or window.runtime.
type Method = "OfflineFixtureStatus" | "ListAccounts" | "ListMailboxes" |
  "ListUnified" | "ListEmails" | "GetOfflineEmail" | "ThreadEmails" | "SearchCurrent";
type SearchTarget = { kind: "inbox" } | { kind: "folder"; accountId: string; mailboxId: string };
type SearchArgs = { target: SearchTarget; query: string };
export type Invoke = (command: "mail_preview", envelope: {
  request: { method: Method; args: readonly unknown[] | SearchArgs };
}) => Promise<unknown>;
export type Key = { accountId: string; id: string };
export type Folder = { accountId: string; id: string };
export type Header = Key & {
  subject: string; preview: string; threadId: string; receivedAt: string;
};
type Attachment = { name: string; mime: string; sizeBytes: string };
export type Detail = Omit<Header, "receivedAt"> & {
  sender: string; bodyFetched: boolean; bodyText: string; attachments: Attachment[];
};
export type Account = { id: string; name: string };
export const PAGE = 25;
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

  async function send(method: Method, args: readonly unknown[] | SearchArgs) {
    if (phase !== "ready") throw unavailable();
    const reply = await invoke("mail_preview", { request: { method, args } });
    assertActive();
    return reply;
  }
  const call = (method: Exclude<Method, "SearchCurrent">, ...args: unknown[]) => send(method, args);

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
    async mailboxes<T>(account: string) {
      return list<T>(await call("ListMailboxes", account));
    },
    async page(folder: Folder | null, offset: number) {
      if (!Number.isSafeInteger(offset) || offset < 0 || offset > MAX_OFFSET || offset % PAGE !== 0) {
        throw new Error("1003 invalid page");
      }
      const rows = list<Header>(await (folder
        ? call("ListEmails", folder.accountId, folder.id, PAGE + 1, offset)
        : call("ListUnified", "inbox", PAGE + 1, offset)));
      if (folder && rows.some((row) => row.accountId !== folder.accountId)) {
        throw new Error("1003 mismatched mailbox account");
      }
      return { rows: rows.slice(0, PAGE), more: rows.length > PAGE && offset + PAGE <= MAX_OFFSET };
    },
    async search(folder: Folder | null, query: string) {
      const text = query.trim();
      if (!text || [...text].length > 128) throw new Error("1003 invalid search");
      const target: SearchTarget = folder
        ? {kind: "folder", accountId: folder.accountId, mailboxId: folder.id}
        : {kind: "inbox"};
      const rows = list<Header>(await send("SearchCurrent", {target, query: text}));
      if (folder && rows.some((row) => row.accountId !== folder.accountId)) {
        throw new Error("1003 mismatched mailbox account");
      }
      return { rows: rows.slice(0, PAGE), limited: rows.length > PAGE };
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
