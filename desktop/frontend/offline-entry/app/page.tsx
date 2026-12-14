"use client";

import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  createOfflineNavigation, createOfflineReader, PAGE, UNIFIED_VIEWS, unifiedLabel,
  type Account, type Detail, type Header, type Key, type Invoke, type MailboxRow, type Destination, type SavedFolder,
} from "@/lib/offline/reader";

type Reader = ReturnType<typeof createOfflineReader>;
type Group = { account: Account; folders: MailboxRow[] };

function injectedTransport() {
  // A dedicated native-host injection only. Do not probe Go, Capacitor,
  // general IPC globals, saved sessions, an HTTP endpoint, or a profile.
  const host = (window as Window & {
    __CZLMAIL_OFFLINE_FIXTURE__?: Readonly<{ invoke: Invoke }>;
  }).__CZLMAIL_OFFLINE_FIXTURE__;
  return host && typeof host.invoke === "function" ? host.invoke : null;
}

export default function OfflinePage() {
  const [reader, setReader] = useState<Reader | null>(null);
  const [groups, setGroups] = useState<Group[]>([]);
  const [saved, setSaved] = useState<SavedFolder[] | null>([]);
  const [startup, setStartup] = useState("正在检查离线示例…");
  useEffect(() => {
    let stale = false;
    const invoke = injectedTransport();
    if (!invoke) {
      setStartup("仅限专用离线示例窗口。");
      return;
    }
    const next = createOfflineReader(invoke);
    const close = () => {
      stale = true;
      next.close();
      setReader(null);
      setGroups([]);
      setSaved([]);
      setStartup("离线窗口已关闭。请重新打开离线示例。");
    };
    // Also discard a renderer restored from history; cached JS state is not
    // a fresh document authorization. Never attempt to reconnect on restore.
    const restored = (event: PageTransitionEvent) => { if (event.persisted) close(); };
    window.addEventListener("pagehide", close);
    window.addEventListener("pageshow", restored);
    void (async () => {
      await next.ready();
      const accounts = await next.accounts();
      const [result, savedFolders] = await Promise.all([
        Promise.all(accounts.map(async (account) => ({
          account, folders: await next.mailboxes(account.id),
        }))),
        next.savedFolders().catch(() => null),
      ]);
      if (stale) return;
      setGroups(result);
      setSaved(savedFolders);
      setReader(next);
    })().catch(() => {
      if (!stale) {
        next.close();
        setStartup("无法读取此离线示例。");
      }
    });
    return () => {
      stale = true;
      next.close();
      window.removeEventListener("pagehide", close);
      window.removeEventListener("pageshow", restored);
    };
  }, []);

  return (
    <main className="flex h-full flex-col overflow-hidden">
      <header className="border-b px-4 py-3">
        <h1 className="font-semibold">CZL Mail · 只读离线示例</h1>
        <p className="text-sm text-muted-foreground">仅显示虚构邮件，不会登录、同步或修改邮件。</p>
      </header>
      {reader ? <OfflineMailbox reader={reader} groups={groups} saved={saved} /> : <p role="status" className="p-4">{startup}</p>}
    </main>
  );
}

function OfflineMailbox({ reader, groups, saved }: {
  reader: Reader; groups: Group[]; saved: SavedFolder[] | null;
}) {
  const [history] = useState(createOfflineNavigation);
  const [position, setPosition] = useState<{
    destination: Destination; listOffset: number; queryOffset: number; query: string; revision: number;
  }>({
    destination: { type: "unified", view: "inbox" },
    listOffset: 0, queryOffset: 0, query: "", revision: 0,
  });
  function selectDestination(destination: Destination) {
    const listOffset = history.position(destination).offset;
    setPosition((previous) => ({
      destination, listOffset, queryOffset: 0, query: "", revision: previous.revision + 1,
    }));
  }
  function submitQuery(query: string) {
    setPosition((previous) => ({ ...previous, query, queryOffset: 0, revision: previous.revision + 1 }));
  }
  function movePage(next: number) {
    if (!position.query && next !== position.listOffset) history.remember(position.destination, next, null);
    setPosition((previous) => ({
      ...previous,
      listOffset: previous.query ? previous.listOffset : next,
      queryOffset: previous.query ? next : 0,
      revision: previous.revision + 1,
    }));
  }
  const { destination, listOffset, queryOffset, query, revision } = position;
  const offset = query ? queryOffset : listOffset;
  const anchor = query ? null : history.position(destination).anchor;
  const activeFolder = destination.type === "folder" ? destination.folder : null;
  return (
    <div className="grid min-h-0 flex-1 gap-3 overflow-auto p-3 md:grid-cols-[minmax(10rem,1fr)_minmax(12rem,2fr)_minmax(15rem,3fr)]">
      <nav aria-label="文件夹" className="min-w-0">
        <section aria-label="统一视图">
          <h2 className="px-2 text-sm font-medium">全部账号</h2>
          <ul>{UNIFIED_VIEWS.map((view) => <li key={view}>
            <Button aria-pressed={destination.type === "unified" && destination.view === view}
              variant="ghost" onClick={() => selectDestination({type: "unified", view})}>
              {unifiedLabel(view)}
            </Button>
          </li>)}</ul>
        </section>
        {saved === null && <p role="status" className="px-2 text-sm">无法读取本地筛选文件夹。</p>}
        {saved && saved.length > 0 && <section aria-label="本地筛选文件夹" className="py-2">
          <h2 className="px-2 text-sm font-medium">筛选文件夹</h2>
          <ul>{saved.map((item) => <li key={item.id}>
            <Button aria-pressed={destination.type === "saved" && destination.saved.id === item.id}
              variant="ghost" className="max-w-full"
              onClick={() => selectDestination({type:"saved",saved:item})}>
              <span className="truncate">{item.name}</span>
            </Button>
          </li>)}</ul>
        </section>}
        {groups.map(({ account, folders }) => <section key={account.id} className="py-2">
          <h2 className="px-2 text-sm font-medium">{account.name}</h2>
          <ul>{folders.map((item) => <li key={item.id}>
            <Button variant="ghost" className="max-w-full"
              aria-pressed={activeFolder?.accountId === account.id && activeFolder.id === item.id}
              onClick={() => selectDestination({type: "folder", folder: { accountId: account.id, id: item.id }})}>
              <span aria-hidden>{ "　".repeat(Math.min(item.depth, 6)) }</span>
              <span className="truncate">{item.label}</span>
              {item.count > 0 && <span className="tabular-nums text-muted-foreground"
                aria-label={(item.countKind === "drafts" ? "草稿 " : "未读 ") + item.count + " 封"}>
                {item.count}
              </span>}
            </Button>
          </li>)}</ul>
        </section>)}
      </nav>
      <OfflinePageSelection key={revision} reader={reader} destination={destination} offset={offset}
        query={query} submitQuery={submitQuery} navigate={movePage} restore={anchor}
        onAnchor={(key) => { if (!query) history.remember(destination, listOffset, key); }} />
    </div>
  );
}

function OfflinePageSelection({
  reader, destination, offset, query, submitQuery, navigate, restore, onAnchor,
}: {
  reader: Reader; destination: Destination; offset: number; query: string;
  submitQuery: (query: string) => void; navigate: (offset: number) => void;
  restore: Key | null; onAnchor: (key: Key | null) => void;
}) {
  // Navigation remounts this entire subtree, including any selected message.
  // Answers from a previous page cannot fill or reopen the current panel.
  const [page, setPage] = useState<{ rows: Header[]; more: boolean; limited?: boolean } | null>(null);
  const [input, setInput] = useState(query);
  const [failed, setFailed] = useState(false);
  const [selection, setSelection] = useState<{ message: Header | null; revision: number }>({
    message: null, revision: 0,
  });
  // The parent keys this panel by navigation revision. Capture only the
  // initial request's identity; later renders cannot retarget that request.
  const [restoreKey] = useState(restore);
  function select(message: Header | null) {
    onAnchor(message);
    setSelection((previous) => ({ message, revision: previous.revision + 1 }));
  }
  const folder = destination.type === "folder" ? destination.folder : null;
  const view = destination.type === "unified" ? destination.view : "inbox";
  const savedId = destination.type === "saved" ? destination.saved.id : null;
  const scopeLabel = destination.type === "saved" ? destination.saved.name :
    folder ? "当前文件夹" : unifiedLabel(view);
  useEffect(() => {
    let stale = false;
    const load = savedId
      ? reader.savedPage(savedId, query, offset)
      : query
        ? reader.search(folder, query, view).then((result) => ({ ...result, more: false }))
        : reader.page(folder, offset, view);
    void load.then(
      (next) => {
        if (stale) return;
        setPage(next);
        if (restoreKey) {
          const message = next.rows.find((row) =>
            row.accountId === restoreKey.accountId && row.id === restoreKey.id);
          if (message) setSelection((previous) =>
            previous.revision === 0 ? {message, revision:1} : previous);
        }
      },
      () => { if (!stale) setFailed(true); },
    );
    return () => { stale = true; };
  }, [reader, folder, offset, query, view, savedId, restoreKey]);

  return <>
    <section aria-label={query ? "本地搜索结果" : "邮件列表"}>
      <form className="flex gap-2 py-2" onSubmit={(event) => {
        event.preventDefault();
        const text = input.trim();
        if (text && [...text].length <= 128) submitQuery(text);
      }}>
        <input className="min-w-0 flex-1 rounded border px-2"
          aria-label={"搜索" + scopeLabel + "缓存"}
          placeholder={"搜索" + scopeLabel + "缓存"}
          value={input} maxLength={256} onChange={(event) => setInput(event.target.value)} />
        <Button type="submit" variant="outline"
          disabled={!input.trim() || [...input.trim()].length > 128}>搜索</Button>
        {query && <Button type="button" variant="ghost" onClick={() => submitQuery("")}>返回邮件列表</Button>}
      </form>
      {failed ? <div role="alert">
        <p>{query ? "无法搜索本地缓存。" : "无法读取文件夹。"}</p>
        <Button variant="outline" onClick={() => navigate(offset)}>重试</Button>
        {(!query || savedId) && offset > 0 && <Button variant="ghost" onClick={() => navigate(offset - PAGE)}>上一页</Button>}
      </div> : !page ? <p role="status">{query ? "正在搜索本地缓存…" : "正在读取…"}</p> :
        page.rows.length === 0 ? <p>{query ? "没有匹配的本地邮件。" : "没有本地邮件。"}</p> :
        <ol className="space-y-1">
          {page.rows.map((row) => <li key={JSON.stringify([row.accountId, row.id])}>
            <Button variant="ghost" className={"max-w-full truncate" + (row.isUnread === true ? " font-semibold" : "")}
              aria-pressed={selection.message?.id === row.id && selection.message.accountId === row.accountId}
              onClick={() => select(row)}>
              {row.isUnread === true && <span className="sr-only">未读：</span>}
              {row.subject || "（无主题）"}
            </Button>
          </li>)}
        </ol>}
      {page?.limited && <p role="status">仅显示前 {PAGE} 封匹配邮件，请缩小查询条件。</p>}
      {(!query || savedId) && page && (offset > 0 || page.more) && <div className="flex gap-2 py-2">
        <Button variant="outline" disabled={offset === 0} onClick={() => navigate(offset - PAGE)}>上一页</Button>
        <Button variant="outline" disabled={!page.more} onClick={() => navigate(offset + PAGE)}>下一页</Button>
      </div>}
    </section>
    {selection.message && <section aria-label="阅读面板" className="min-w-0">
      <Button variant="ghost" onClick={() => select(null)}>关闭邮件</Button>
      <OfflineDetail key={selection.revision} reader={reader} message={selection.message} select={select} />
    </section>}
  </>;
}

function OfflineDetail({ reader, message, select }: {
  reader: Reader; message: Header; select: (key: Header) => void;
}) {
  const [detail, setDetail] = useState<Detail | null>(null);
  const [error, setError] = useState(false);
  const [thread, setThread] = useState<Header[]>([]);
  const [threadFailed, setThreadFailed] = useState(false);
  useEffect(() => {
    let stale = false;
    void reader.detail(message).then(
      (value) => {
        if (stale) return;
        setDetail(value);
        void reader.thread(value).then(
          (rows) => { if (!stale) setThread(rows); },
          () => { if (!stale) setThreadFailed(true); },
        );
      },
      () => { if (!stale) setError(true); },
    );
    return () => { stale = true; };
  }, [reader, message]);
  if (error) return <p role="alert">无法读取本地邮件。</p>;
  if (!detail) return <p role="status">正在读取邮件…</p>;

  return <article aria-label="只读邮件" className="min-w-0">
    <h2 className="font-medium">{detail.subject || "（无主题）"}</h2>
    <time className="text-sm text-muted-foreground">{message.receivedAt}</time>
    <p>{detail.sender}</p>
    {detail.attachments.length > 0 && <ul aria-label="附件信息">
      {detail.attachments.map((item, i) =>
        <li key={i}>{item.name} · {item.mime} · {item.sizeBytes} 字节</li>)}
    </ul>}
    {!detail.bodyFetched && <p>正文未缓存，仅显示摘要。</p>}
    <p className="whitespace-pre-wrap break-words">{detail.bodyText || detail.preview}</p>
    {threadFailed && <p role="status">无法读取本地会话。</p>}
    {thread.length > 1 && <ol aria-label="会话邮件" className="py-2">
      {thread.map((row) => <li key={row.id}>
        <Button variant="ghost" disabled={row.id === detail.id} onClick={() => select(row)}>
          {row.subject || "（无主题）"}
        </Button>
      </li>)}
    </ol>}
  </article>;
}
