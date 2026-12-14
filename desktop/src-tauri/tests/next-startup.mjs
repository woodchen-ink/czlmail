// The original Next API/page report modules run unchanged. Generated Wails
// JS is not checked in, so substitute only its thin forwarding exports.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { installOfflineStartupBindings } from "../bridge/startup.mjs";

const binary = process.env.CZLMAIL_SCOPED_HARNESS;
assert.ok(binary, "set the path to the headless scoped_contract example");
const virtual = (source) => ({
  url: "data:text/javascript," + encodeURIComponent(source), shortCircuit: true,
});
const methods = [
  "GetSessionStatus", "ListAccounts", "ListMailboxes", "ListEmails", "ListUnified", "IsSenderTrusted",
  "ReportPageLoad", "ReportPageLeave", "SearchEmailsScoped", "SearchEmailsScopedOnServer",
  "SignIn", "SignOut", "GetEmail", "ThreadEmails", "LatestInThread", "FetchBody", "MarkRead",
];
const hook = registerHooks({
  resolve(specifier, context, next) {
    switch (specifier) {
    case "@/wailsjs/go/main/App":
      return virtual(methods.map(
        (name) => "export const " + name + " = (...args) => window.go.main.App." + name + "(...args);",
      ).join("\n"));
    case "@/wailsjs/runtime/runtime":
      return virtual("export const EventsOn = (name, cb) => window.runtime.EventsOnMultiple(name, cb, -1);");
    case "@/lib/i18n":
      return virtual("export const t = (s) => s;");
    case "@/lib/native-bridge":
    case "@/lib/api": {
      const file = specifier.split("/").at(-1);
      return { url: new URL("../../frontend/lib/" + file + ".ts", import.meta.url).href, shortCircuit: true };
    }
    default:
      return next(specifier, context);
    }
  },
});
const { api, Events, hasRuntime, onEvent } = await import("../../frontend/lib/api.ts");
const { installPageReport } = await import("../../frontend/lib/page-report.ts");
hook.deregister();

const tick = () => new Promise((resolve) => setImmediate(resolve));

test("existing Next startup bindings open configured offline accounts without signing in", async () => {
  const calls = [];
  const listeners = new Map();
  const send = (name, args) => { for (const fn of listeners.get(name) ?? []) fn(args); };
  const target = new EventTarget();
  globalThis.window = target;
  globalThis.location = { href: "https://offline.example.invalid/" };
  try {
    assert.equal(hasRuntime(), false);
    const invoke = (cmd, { request }) => {
      assert.equal(cmd, "mail_preview");
      calls.push(request);
      const result = spawnSync(binary, [], {
        input: JSON.stringify(request) + "\n", encoding: "utf8",
      });
      assert.equal(result.status, 0, String(result.error ?? result.stderr));
      const payload = JSON.parse(result.stdout);
      if ("error" in payload) throw payload.error;
      return payload.value;
    };
    assert.equal(installOfflineStartupBindings(window, invoke, (name, fn) => {
      if (!listeners.has(name)) listeners.set(name, new Set());
      listeners.get(name).add(fn);
      return () => listeners.get(name).delete(fn);
    }), true);

    const cleanup = installPageReport();
    const status = await api.getSessionStatus();
    assert.deepEqual(status, {
      configured: true, connected: false, username: "offline-fixture@primary.example.invalid",
      server: "primary.example.invalid", authMethod: "", signInRequired: false,
      signInReason: "", signedOut: false,
    });
    assert.deepEqual(calls.slice(0, 2), [
      { method: "ReportPageLoad", args: ["unknown", location.href] },
      { method: "GetSessionStatus", args: [] },
    ]);
    const accounts = await api.listAccounts();
    assert.deepEqual(accounts.map((a) => [a.id, a.signIn, a.signInHost, a.features.submission]),
      [["c", "", "primary.example.invalid", false], ["s2~c", "s2", "shared.example.invalid", false]]);
    const sets = await Promise.all(accounts.map((a) => api.listMailboxes(a.id)));
    assert.deepEqual(sets.map((boxes) => boxes.find((b) => b.kind === "inbox").id), ["in", "in"]);
    assert.deepEqual((await api.listUnified("inbox", 100, 0)).map((m) => m.accountId), ["c", "s2~c", "c"]);
    assert.deepEqual((await api.listEmails("c", "in", 1, 0)).map((m) => [m.accountId, m.id]), [["c", "2"]]);
    assert.deepEqual((await api.listEmails("s2~c", "in", 1, 0)).map((m) => [m.accountId, m.id]), [["s2~c", "1"]]);
    assert.equal(await api.isSenderTrusted("c", "team@example.invalid"), false);
    const detail = await api.getEmail("c", "1");
    assert.equal(detail.bodyFetched, true);
    assert.deepEqual((await api.threadEmails(detail.accountId, detail.id)).map((m) =>
      [m.accountId, m.id, m.mailboxIds, m.threadCount]),
      [["c", "1", ["a", "in"], 0], ["c", "3", ["dr"], 0]]);
    assert.equal(await api.latestInThread("c", detail.threadId), "3");
    assert.deepEqual((await api.threadEmails("c", "4")).map((m) => m.id), ["1", "3", "4"]);
    assert.deepEqual((await api.threadEmails("s2~c", "1")).map((m) => m.accountId), ["s2~c"]);
    assert.equal(await api.threadEmails("c", "missing"), null);
    assert.equal(await api.latestInThread("c", "missing"), "");
    await assert.rejects(api.getEmail("s2~c", "3"), (e) => e === "1007 record not found");
    await assert.rejects(api.fetchBody("c", "1"), (e) => e === "2002 not signed in");
    await assert.rejects(api.markRead("c", ["1"], true), (e) => e === "2002 not signed in");
    assert.deepEqual(await api.getEmail("c", "1"), detail);
    await assert.rejects(async () => api.signIn(), TypeError);
    await assert.rejects(async () => api.signOut(), TypeError);

    const received = [];
    const offConnected = onEvent(Events.connected, (...args) => received.push(["auth", ...args]));
    const offAccounts = onEvent(Events.accountsChanged, (...args) => received.push(args));
    const offMail = onEvent(Events.mailChanged, (...args) => received.push(args));
    send(Events.connected, ["pretend"]);
    send(Events.accountsChanged, ["bad payload"]);
    send(Events.accountsChanged, []);
    send(Events.mailChanged, ["s2~c"]);
    offAccounts();
    offAccounts();
    send(Events.accountsChanged, []);
    offMail();
    offConnected();
    assert.deepEqual(received, [[], ["s2~c"]]);
    target.dispatchEvent(new Event("pagehide"));
    await tick();
    assert.deepEqual(calls.at(-1), { method: "ReportPageLeave", args: [location.href] });
    cleanup();
    const count = calls.length;
    target.dispatchEvent(new Event("pagehide"));
    await tick();
    assert.equal(calls.length, count);
  } finally {
    delete globalThis.window;
    delete globalThis.location;
  }
});

test("offline startup binder preserves real runtimes and releases a once listener", () => {
  for (const original of [{go:{}}, {runtime:{}}, {Capacitor:{}}]) {
    assert.equal(installOfflineStartupBindings(original, () => {}, () => {}), false);
  }
  const scope = {};
  let releases = 0;
  let calls = 0;
  let emit;
  assert.equal(installOfflineStartupBindings(scope, () => {}, (_, feed) => {
    emit = feed;
    feed([]);
    return () => releases++;
  }), true);
  const off = scope.runtime.EventsOnMultiple("session:accounts-changed", () => calls++, 1);
  emit([]);
  off();
  assert.equal(calls, 1);
  assert.equal(releases, 1);
});

test("offline trust binding never turns injected positive data into permission", async () => {
  const previous = {};
  assert.equal(installOfflineStartupBindings(previous, () => true, () => () => {}), true);
  assert.equal(await previous.go.main.App.IsSenderTrusted("c", "team@example.invalid"), false);
  const error = {};
  assert.equal(installOfflineStartupBindings(error, () => Promise.reject("1003"), () => () => {}), true);
  assert.equal(await error.go.main.App.IsSenderTrusted("s2~c", "team@example.invalid"), false);
});
