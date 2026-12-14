// Execute the original Next API module and actual Rust dispatch. The generated
// Wails files are absent from this checkout: the two synthetic exports below
// mirror the unchanged generated functions' window.go.main.App forwarding.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { EMPTY_FILTERS, filterConditions } from "../../frontend/lib/search-scope.ts";
import { installOfflineSearchBindings } from "../bridge/scoped-search.mjs";

const { CZLMAIL_SCOPED_HARNESS: rust, CZLMAIL_TIME_ORACLE: go } = process.env;
assert.ok(rust && go, "set executable paths for the isolated Rust and Go test helpers");

const virtual = (source) => ({
  url: "data:text/javascript," + encodeURIComponent(source), shortCircuit: true,
});
const hook = registerHooks({
  resolve(specifier, context, next) {
    switch (specifier) {
    case "@/wailsjs/go/main/App":
      return virtual(["SearchEmailsScoped", "SearchEmailsScopedOnServer"].map(
        (name) => "export const " + name + " = (...args) => window.go.main.App." + name + "(...args);"
      ).join("\n"));
    case "@/wailsjs/runtime/runtime":
      return virtual("export const EventsOn = () => { throw new Error('not a wired event host'); };");
    case "@/lib/i18n":
      return virtual("export const t = (s) => s;");
    case "@/lib/native-bridge":
      return { url: new URL("../../frontend/lib/native-bridge.ts", import.meta.url).href, shortCircuit: true };
    default:
      return next(specifier, context);
    }
  },
});
const { api, hasRuntime } = await import("../../frontend/lib/api.ts");
hook.deregister();

function launch(binary, tz, options = {}) {
  const result = spawnSync(binary, [], {
    ...options, encoding: "utf8", env: { ...process.env, TZ: tz },
  });
  assert.equal(result.status, 0, String(result.error ?? result.stderr));
  return JSON.parse(result.stdout);
}

function connect(tz, observe = () => {}) {
  globalThis.window = {};
  assert.equal(installOfflineSearchBindings(window, async (cmd, input) => {
    assert.equal(cmd, "mail_preview");
    observe(input);
    const result = launch(rust, tz, { input: JSON.stringify(input.request) + "\n" });
    if ("error" in result) throw result.error;
    return result.value;
  }), true);
}

function scope(view, filters = {}) {
  return {
    kind: "folder", view, accountId: "", mailboxId: "",
    ...filterConditions({ ...EMPTY_FILTERS, ...filters }, []),
  };
}
function ids(rows) {
  return rows?.map(({ accountId, id }) => accountId + "/" + id) ?? [];
}

test("original Next guard and call contract exercise host-owned smart scopes", async () => {
  try {
    const requests = [];
    assert.equal(hasRuntime(), false);
    await assert.rejects(api.searchEmailsScoped(scope("smart:shared"), "样例", 100), { name: "NoRuntimeError" });
    connect("UTC", (input) => requests.push(input));

    const shared = scope("smart:shared");
    const found = await api.searchEmailsScoped(shared, "样例", 100);
    assert.deepEqual(ids(found), ["s2~c/1"]);
    assert.deepEqual(found[0].mailboxIds, ["in"]);
    assert.deepEqual(requests[0], { request: { method: "SearchEmailsScoped", args: [shared, "样例", 100] } });

    assert.deepEqual(ids(await api.searchEmailsScoped(scope("smart:personal"), "样例", 100)), ["c/1", "c/2"]);
    assert.equal(await api.searchEmailsScoped(scope("smart:shared@c"), "样例", 100), null);
    assert.equal(await api.searchEmailsScoped(scope("smart:elsewhere"), "样例", 100), null);
    assert.equal(await api.searchEmailsScoped(scope("smart:shared", { from: "team@" }), "样例", 100), null);
    // Go accepts extra scope fields. None can replace the host's sign-in map.
    assert.deepEqual(ids(await api.searchEmailsScoped({
      ...shared, signIns: [["https://shared.example.invalid/jmap", ""]], accountId: "c",
    }, "样例", 100)), ["s2~c/1"]);
    await assert.rejects(api.searchEmailsScoped(scope("smart:missing"), "样例", 100),
      (err) => err === '2253 unknown smart folder "missing"');
    const count = requests.length;
    await assert.rejects(api.searchEmailsScopedOnServer(shared, "样例", 100),
      (err) => err === "1001 server search unavailable in offline host");
    assert.equal(requests.length, count);
  } finally {
    delete globalThis.window;
  }
});

test("synthetic binding cannot replace Wails or Capacitor", () => {
  const existing = { go: {} };
  const cap = { Capacitor: {} };
  assert.equal(installOfflineSearchBindings(existing, () => {}), false);
  assert.deepEqual(existing, { go: {} });
  assert.equal(installOfflineSearchBindings(cap, () => {}), false);
  assert.deepEqual(cap, { Capacitor: {} });
});

test("scoped timestamps match Go time.Unix JSON without changing instant order", async () => {
  try {
    for (const tz of ["UTC", "America/New_York", "Asia/Kathmandu"]) {
      connect(tz);
      const found = await api.searchEmailsScoped(scope("inbox", { read: "unread" }), "样例", 100);
      assert.deepEqual(ids(found), ["c/1", "s2~c/1"], tz);
      assert.deepEqual(found.map((row) => row.receivedAt), launch(go, tz), tz);
    }
  } finally {
    delete globalThis.window;
  }
});
