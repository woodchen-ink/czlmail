/* eslint-disable @typescript-eslint/no-require-imports -- Matches the existing Node CJS regression harness. */
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const ts = require("typescript");

/** A controllable network response keeps synchronization pending while local actions are exercised. */
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

/** Render the workspace with persistent hook slots and mocked binding calls, without a browser. */
function workspace() {
  const slots = [];
  let cursor = 0;
  const errors = [];
  const notices = [];
  let network = deferred();
  const calls = { flush: 0, sync: 0, open: 0, created: [], moved: [] };
  let flushError = null;
  const doc = {
    note: null, text: "", dirty: false, error: "",
    flush: async () => { calls.flush++; if (flushError) throw flushError; },
    open: async (vaultId, id) => { calls.open++; doc.note = { vaultId, id, name: "example.md", parentId: "", revision: 2 }; },
    getNote: () => doc.note,
    refresh: async () => {},
  };
  const react = {
    useState: (initial) => {
      const index = cursor++;
      if (!(index in slots)) slots[index] = initial;
      return [slots[index], (value) => { slots[index] = typeof value === "function" ? value(slots[index]) : value; }];
    },
    useRef: (initial) => {
      const index = cursor++;
      if (!(index in slots)) slots[index] = { current: initial };
      return slots[index];
    },
    useCallback: (fn) => fn,
    useEffect: () => {},
  };
  const noteApi = {
    bind: async () => ({ id: "vault" }),
    sync: async () => { calls.sync++; return network.promise; },
    nudge: async () => {}, retry: async () => {},
    create: async (value, directory) => { calls.created.push(value); return { ...value, id: "created", directory }; },
    read: async (vaultId, id) => ({ vaultId, id, name: "example.md", parentId: "", revision: 9 }),
    move: async (value) => { calls.moved.push(value); return value; },
    previewLink: async () => ({ previewType: "image/png", entry: { name: "image.png" } }),
  };
  const ui = new Proxy({}, { get: (_target, key) => key });
  const modules = {
    react,
    "react/jsx-runtime": { jsx: (type, props) => ({ type, props }), jsxs: (type, props) => ({ type, props }), Fragment: "Fragment" },
    sonner: { toast: { error: (value) => errors.push(value), success: (value) => notices.push(value), warning: (value) => notices.push(value) } },
    "react-resizable-panels": { usePanelRef: () => ({ current: null }) },
    "@/lib/api": { api: { listAccounts: async () => [{ id: "account", isPersonal: true }] }, errorMessage: (err) => err.message },
    // 主登录的服务器有文件存储: 笔记照常可用 (能力隐藏的界面另有测试)。
    "@/lib/account-features": {
      usePrimarySupports: () => true,
      primaryPersonal: (accounts) => accounts.find((a) => a.isPersonal && !a.signIn),
    },
    "@/lib/notes/api": { noteApi, noteEvents: {} },
    "@/lib/notes/use-note-document": { useNoteDocument: () => doc },
    "@/lib/i18n": { t: (value, ...values) => values.reduce((text, item, index) => text.replace(`{${index}}`, item), value) },
    "@/components/locale-provider": { useI18n: () => {} },
    // Exercise the wide (desktop) layout; the compact split only changes which pane is visible.
    "@/lib/use-compact": { useCompact: () => false },
    "@/lib/use-edge-swipe": { useEdgeSwipe: () => () => {} },
    "@/lib/utils": { cn: (...parts) => parts.filter(Boolean).join(" ") },
  };
  /** Transpile production sources and resolve only explicit dependencies against this harness. */
  function load(relative) {
    const file = path.resolve(__dirname, relative);
    const output = ts.transpileModule(fs.readFileSync(file, "utf8"), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
    }).outputText;
    const mod = { exports: {} };
    vm.runInNewContext(output, {
      module: mod, exports: mod.exports,
      require: (name) => modules[name] ?? ui,
      localStorage: { setItem: () => {} }, crypto: { randomUUID: () => "request-id" },
    });
    return mod.exports;
  }
  modules["@/lib/notes/use-note-sync"] = load("use-note-sync.ts");
  const { NotesShell } = load("../../components/notes/notes-shell.tsx");
  return {
    calls, errors, notices, get network() { return network; },
    nextSync: () => { network = deferred(); },
    failFlush: (err) => { flushError = err; },
    render: () => { cursor = 0; return NotesShell({ active: true }); },
  };
}

/** Find a rendered element without executing child components or mounting an editor. */
function find(node, predicate) {
  if (!node || typeof node !== "object") return null;
  if (Array.isArray(node)) {
    for (const child of node) { const match = find(child, predicate); if (match) return match; }
    return null;
  }
  return predicate(node) ? node : find(node.props?.children, predicate);
}

/** Drain async action callbacks while deliberately leaving the network response unsettled. */
async function settle() {
  await new Promise((resolve) => setImmediate(resolve));
}

/** Open the initial Notes root using the real workspace button callback. */
async function start(app) {
  const button = find(app.render(), (node) => node.type === "Button" && node.props.children === "开始使用笔记");
  assert.ok(button);
  button.props.onClick();
  await settle();
}

/** Select the sync control from the actual rendered workspace. */
function syncButton(app) {
  return find(app.render(), (node) => node.type === "Button" && node.props["aria-label"] === "立即同步");
}

/** Click a note through the real directory callback and wait for the local open action. */
async function openNote(app) {
  const tree = find(app.render(), (node) => node.type === "NoteTree");
  assert.ok(tree);
  tree.props.onOpen({ vaultId: "vault", id: "note", parentId: "", name: "example.md" });
  await settle();
}

test("root creation ignores the last selected folder and folder menus remain scoped", async () => {
  const app = workspace(); await start(app);
  const tree = () => find(app.render(), (node) => node.type === "NoteTree");
  const folder = { vaultId: "vault", id: "folder", parentId: "", name: "A", directory: true };
  tree().props.onFolder(folder);
  find(app.render(), (node) => node.props?.["aria-label"] === "新建文件夹").props.onClick();
  find(app.render(), (node) => node.props?.["aria-label"] === "名称").props.onChange({ target: { value: "Root folder" } });
  find(app.render(), (node) => node.type === "Button" && node.props.children === "确定").props.onClick(); await settle();
  assert.equal(app.calls.created[0].parentId, "");
  tree().props.onAction(folder, "folder");
  find(app.render(), (node) => node.props?.["aria-label"] === "名称").props.onChange({ target: { value: "Child" } });
  find(app.render(), (node) => node.type === "Button" && node.props.children === "确定").props.onClick(); await settle();
  assert.equal(app.calls.created[1].parentId, "folder");
  tree().props.onRootAction("folder");
  find(app.render(), (node) => node.props?.["aria-label"] === "名称").props.onChange({ target: { value: "Another root" } });
  find(app.render(), (node) => node.type === "Button" && node.props.children === "确定").props.onClick(); await settle();
  assert.equal(app.calls.created[2].parentId, "");
  app.network.resolve(); await settle();
});

test("tree moves flush and read the current revision, not the stale drag snapshot", async () => {
  const app = workspace(); await start(app);
  const tree = find(app.render(), (node) => node.type === "NoteTree");
  tree.props.onMove({ vaultId: "vault", id: "note", name: "stale.md", revision: 1 }, "destination"); await settle();
  assert.equal(app.calls.moved[0].expectedRevision, 9);
  assert.equal(app.calls.moved[0].name, "example.md");
  assert.equal(app.calls.moved[0].parentId, "destination");
  app.network.resolve(); await settle();
});

test("attachments use the document pane and opening a note clears that preview", async () => {
  const app = workspace(); await start(app);
  find(app.render(), (node) => node.type === "NoteTree").props.onOpen({ vaultId: "vault", id: "image", attachment: true, name: "image.png" }); await settle();
  assert.ok(find(app.render(), (node) => node.type === "NoteAttachmentPane"));
  assert.equal(find(app.render(), (node) => node.type === "NoteAttachmentDialog"), null);
  await openNote(app);
  assert.equal(find(app.render(), (node) => node.type === "NoteAttachmentPane"), null);
  assert.equal(find(app.render(), (node) => node.props?.["aria-label"] === "导入笔记"), null);
  assert.equal(find(app.render(), (node) => node.props?.["aria-label"] === "导出笔记库"), null);
  app.network.resolve(); await settle();
});

test("a failed local save blocks tree moves without losing the current document", async () => {
  const app = workspace(); await start(app); app.network.resolve(); await settle();
  app.failFlush(new Error("save failed"));
  find(app.render(), (node) => node.type === "NoteTree").props.onMove({ vaultId: "vault", id: "note" }, "destination"); await settle();
  assert.equal(app.calls.moved.length, 0); assert.deepEqual(app.errors, ["save failed"]);
});

test("first initialization opens downloaded notes before the full synchronization finishes", async () => {
  const app = workspace();
  await start(app);
  assert.equal(app.calls.sync, 1);
  assert.equal(syncButton(app).props.disabled, true);
  await openNote(app);
  assert.equal(app.calls.open, 1);
  app.network.resolve();
  await settle();
  assert.equal(syncButton(app).props.disabled, false);
});

test("manual synchronization flushes first but does not lock note selection", async () => {
  const app = workspace();
  await start(app);
  app.network.resolve();
  await settle();
  const before = app.calls.flush;
  app.nextSync();
  syncButton(app).props.onClick();
  syncButton(app).props.onClick();
  await openNote(app);
  assert.equal(syncButton(app).props.disabled, true);
  assert.equal(app.calls.sync, 2, "duplicate sync calls share one pending request");
  assert.equal(app.calls.flush, before + 1);
  assert.equal(app.calls.open, 1);
  app.network.resolve();
  await settle();
});

test("the sync button reports what is left; background syncs stay quiet", async () => {
  const app = workspace();
  await start(app);
  app.network.resolve(0);
  await settle();
  assert.deepEqual(app.notices, [], "the first sync after binding is not announced");
  app.nextSync();
  syncButton(app).props.onClick();
  await settle();
  app.network.resolve(2);
  await settle();
  assert.deepEqual(app.notices, ["2 项未能同步"]);
  app.nextSync();
  syncButton(app).props.onClick();
  await settle();
  app.network.resolve(0);
  await settle();
  assert.deepEqual(app.notices, ["2 项未能同步", "已同步"]);
  assert.deepEqual(app.errors, []);
});

test("an account-wide failure is said once in the sidebar, not above the open note", async () => {
  const app = workspace(); await start(app); app.network.resolve(0); await settle();
  await openNote(app);
  const texts = [];
  (function walk(node) {
    if (!node || typeof node !== "object") return;
    if (Array.isArray(node)) return node.forEach(walk);
    if (typeof node.props?.children === "string") texts.push(node.props.children);
    walk(node.props?.children);
  })(app.render());
  assert.equal(texts.some((text) => text.includes("同步未完成")), false);
  assert.ok(find(app.render(), (node) => node.type === "NoteProblems"));
});

test("failed synchronization reports an error and leaves local notes usable", async () => {
  const app = workspace();
  await start(app);
  app.network.reject(new Error("offline"));
  await settle();
  assert.deepEqual(app.errors, ["offline"]);
  assert.equal(syncButton(app).props.disabled, false);
  await openNote(app);
  assert.equal(app.calls.open, 1);
});

test("failed local flush prevents synchronization and allows retry after recovery", async () => {
  const app = workspace();
  app.failFlush(new Error("save failed"));
  await start(app);
  assert.equal(app.calls.sync, 0);
  assert.deepEqual(app.errors, ["save failed"]);
  assert.equal(syncButton(app).props.disabled, false);
  app.failFlush(null);
  syncButton(app).props.onClick();
  await settle();
  assert.equal(app.calls.sync, 1);
  app.network.resolve();
  await settle();
  assert.equal(syncButton(app).props.disabled, false);
});
