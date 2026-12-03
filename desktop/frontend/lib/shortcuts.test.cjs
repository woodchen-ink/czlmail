/* eslint-disable @typescript-eslint/no-require-imports -- Standalone CommonJS Node test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");
const ts = require("typescript");

const source = fs.readFileSync(path.join(__dirname, "shortcuts.ts"), "utf8");
const output = ts.transpileModule(source, { compilerOptions: {
  module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true,
} }).outputText;

/** Load lib/shortcuts with a fresh localStorage; i18n and React are stubbed. */
function load({ saved = null, mac = false } = {}) {
  const storage = new Map(saved === null ? [] : [["czlmail.shortcuts", JSON.stringify(saved)]]);
  const window = {
    localStorage: {
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => storage.set(key, value),
      removeItem: (key) => storage.delete(key),
    },
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() {},
  };
  const modules = { "@/lib/i18n": { t: (s) => s }, react: { useSyncExternalStore: () => undefined } };
  const compiled = { exports: {} };
  vm.runInNewContext(output, {
    module: compiled, exports: compiled.exports, require: (name) => modules[name], window,
    navigator: { userAgent: mac ? "Macintosh" : "Windows NT 10.0" }, Event: class { constructor(type) { this.type = type; } },
  });
  return { api: compiled.exports, storage };
}

const key = (k, mods = {}) => ({ key: k, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, isComposing: false, ...mods });

test("Send defaults to Ctrl/⌘+Shift+Enter and plain Ctrl+Enter does not send", () => {
  const { api } = load();
  assert.deepEqual([...api.getShortcuts().send], ["Ctrl+Shift+Enter", "Shift+Meta+Enter"]);
  assert.equal(api.isSendShortcut(key("Enter", { ctrlKey: true, shiftKey: true })), true);
  assert.equal(api.isSendShortcut(key("Enter", { metaKey: true, shiftKey: true })), true);
  assert.equal(api.isSendShortcut(key("Enter", { ctrlKey: true })), false);
  assert.equal(api.isSendShortcut(key("Enter", { ctrlKey: true, shiftKey: true, isComposing: true })), false);
});

test("Send can be rebound, e.g. to Ctrl+Enter, and the change is stored", () => {
  const { api, storage } = load();
  api.removeShortcutKey("send", "Ctrl+Shift+Enter");
  assert.equal(api.addShortcutKey("send", "Ctrl+Enter"), null);
  assert.equal(api.isSendShortcut(key("Enter", { ctrlKey: true })), true);
  assert.equal(api.isSendShortcut(key("Enter", { ctrlKey: true, shiftKey: true })), false);
  assert.deepEqual(JSON.parse(storage.get("czlmail.shortcuts")), { send: ["Shift+Meta+Enter", "Ctrl+Enter"] });
  api.resetShortcuts();
  assert.equal(storage.has("czlmail.shortcuts"), false);
  assert.equal(api.isSendShortcut(key("Enter", { ctrlKey: true, shiftKey: true })), true);
});

test("Send only takes keys that cannot be typed into the message", () => {
  const { api } = load();
  for (const k of ["s", "Shift+Enter", "#", "ArrowDown", "Shift+s"]) assert.equal(api.addShortcutKey("send", k), "sendNeedsModifier", k);
  for (const k of ["Enter", "Space", "Ctrl+c", "Alt+F10", "Ctrl+Shift+k", "Shift+Meta+k"]) assert.equal(api.addShortcutKey("send", k), "reserved", k);
  for (const k of ["Alt+s", "Meta+Enter", "F9", "Shift+F9", "Ctrl+Alt+Shift+Enter"]) assert.equal(api.addShortcutKey("send", k), null, k);
  // Other actions keep taking single keys, and the compose-only keys stay free for them.
  assert.equal(api.addShortcutKey("archive", "Alt+F10"), null);
});

test("a key moves between Send and a mail action, and bad stored keys are dropped", () => {
  const { api } = load();
  assert.equal(api.addShortcutKey("archive", "Ctrl+Shift+Enter"), "send");
  assert.deepEqual([...api.getShortcuts().send], ["Shift+Meta+Enter"]);
  assert.equal(api.shortcutActionOf(key("Enter", { ctrlKey: true, shiftKey: true })), "archive");

  const stored = load({ saved: { send: ["s", "Ctrl+Enter", "Alt+F10"] } }).api;
  assert.deepEqual([...stored.getShortcuts().send], ["Ctrl+Enter"]);
});

test("the Send hint shows the key for this platform only", () => {
  assert.equal(load().api.sendShortcutText(["Ctrl+Shift+Enter", "Shift+Meta+Enter"]), "Ctrl+Shift+Enter");
  assert.equal(load({ mac: true }).api.sendShortcutText(["Ctrl+Shift+Enter", "Shift+Meta+Enter"]), "⌘+Shift+Enter");
  assert.equal(load().api.sendShortcutText(["Ctrl+Enter", "Alt+s"]), "Ctrl+Enter / Alt+S");
  assert.equal(load({ mac: true }).api.sendShortcutText(["Ctrl+Enter", "Meta+s"]), "Ctrl+Enter / ⌘+S");
  assert.equal(load().api.sendShortcutText([]), "");
  assert.equal(load().api.sendAriaKeys(["Ctrl+Shift+Enter", "Shift+Meta+Enter"]), "Control+Shift+Enter Shift+Meta+Enter");
  assert.equal(load().api.sendAriaKeys([]), undefined);
});

test("Shift+Delete deletes permanently, plain Delete moves to the trash", () => {
  const { api } = load();
  assert.equal(api.shortcutActionOf(key("Delete")), "trash");
  assert.equal(api.shortcutActionOf(key("Delete", { shiftKey: true })), "trashForever");
});

test("List selection and paging keys (as in Outlook) cannot be bound to actions", () => {
  const { api } = load();
  for (const k of ["Shift+ArrowDown", "Ctrl+Shift+ArrowUp", "Ctrl+ArrowDown", "Home", "Shift+End", "PageDown", "Ctrl+Shift+PageUp", "Ctrl+Space", "Ctrl+a"]) {
    assert.equal(api.addShortcutKey("next", k), "reserved", k);
  }
  assert.equal(api.addShortcutKey("next", "n"), null);
});
