import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const script = readFileSync(new URL("../preview/mail.js", import.meta.url), "utf8");
const tick = () => new Promise((resolve) => setImmediate(resolve));

function setup(invoke) {
  const element = () => ({
    children: [],
    textContent: "",
    setAttribute(key, value) { this[key] = value; },
    append(...items) { this.children.push(...items); },
    replaceChildren(...items) { this.children = items.flatMap((node) => node.children); },
  });
  const nodes = Object.fromEntries(["all","unread","personal","shared","heading","messages","status"].map((key) => [key,element()]));
  const document = {
    getElementById: (id) => nodes[id],
    querySelectorAll: () => [nodes.all, nodes.unread, ...nodes.personal.children, ...nodes.shared.children],
    createElement: element,
    createDocumentFragment: element,
  };
  vm.runInNewContext(script, { document, window: { __TAURI__: { core: { invoke } } } });
  return nodes;
}

test("real preview handler uses scoped IDs and text nodes", async () => {
  const calls = [];
  const ui = setup(async (command, {request}) => {
    assert.equal(command, "mail_preview");
    calls.push(JSON.stringify(request));
    if (request.method === "ListMailboxes") return [{ id: "in", name: "Inbox" }];
    if (request.method === "ListUnified") return null;
    return [{ accountId: "s2~c", subject: "<b>Literal</b>", preview: "Text", receivedAt: "2023-11-14T22:16:40Z" }];
  });
  await tick();
  assert.equal(ui.status.textContent, "此文件夹为空");
  await ui.shared.children[0].onclick();
  assert.deepEqual(JSON.parse(calls.at(-1)), {method:"ListEmails",args:["s2~c","in",50,0]});
  assert.equal(ui.messages.children[0].children[0].textContent, "<b>Literal</b>");
});

test("late inbox results do not replace the selected unread list", async () => {
  let finish;
  const ui = setup(async (_, {request}) => {
    if (request.method !== "ListUnified") return [];
    if (request.args[0] === "inbox") return new Promise((resolve) => { finish = resolve; });
    return null;
  });
  await ui.unread.onclick();
  finish([{ subject: "stale" }]);
  await tick();
  assert.equal(ui.heading.textContent, "全部账号 · 未读");
  assert.equal(ui.messages.children.length, 0);
  assert.equal(ui.unread["aria-pressed"], "true");
});
