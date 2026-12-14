import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import { installOfflineStartupBindings } from "../preview/bridge/startup.mjs";

const script = readFileSync(new URL("../preview/mail.js", import.meta.url), "utf8");
const page = readFileSync(new URL("../preview/index.html", import.meta.url), "utf8");
const tick = () => new Promise((resolve) => setImmediate(resolve));

function setup(invoke, lifecycle, useBridge = false) {
  const element = () => ({
    children: [],
    textContent: "",
    setAttribute(key, value) { this[key] = value; },
    append(...items) { this.children.push(...items); },
    replaceChildren(...items) { this.children = items.flatMap((node) => node.children); },
  });
  const nodes = Object.fromEntries(
    [...page.matchAll(/\bid="([^"]+)"/g)].map(([, key]) => [key, element()])
  );
  const document = {
    getElementById: (id) => nodes[id],
    querySelectorAll: () => [nodes.all, nodes.unread, ...nodes.personal.children, ...nodes.shared.children],
    createElement: element,
    createDocumentFragment: element,
  };
  const window = { __TAURI__: { core: { invoke } } };
  if (useBridge) installOfflineStartupBindings(window, invoke, () => () => {});
  const context = { document, window };
  if (lifecycle) {
    document.addEventListener = (name, listener) => { lifecycle[name] = listener; };
    window.addEventListener = (name, listener) => { lifecycle[name] = listener; };
    context.location = { href: "tauri://localhost/" };
    context.performance = { getEntriesByType: () => [{ type: "reload" }] };
    lifecycle.document = document;
  }
  vm.runInNewContext(script, context);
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
  assert.deepEqual(JSON.parse(calls.at(-1)), {method:"ListEmails",args:["s2~c","in",3,0]});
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

test("two-row lookahead does not skip rows; back restores the current page", async () => {
  const rows = ["1","2","3"].map((id) => ({ accountId:"s2~c",id,subject:id }));
  const ui = setup(async (_, {request:{method,args}}) => {
    if (method === "ListMailboxes") return [];
    if (method === "GetOfflineEmail") {
      assert.deepEqual([...args],["s2~c","3"]);
      return { ...rows[2], bodyText:"<img>\ntext", bodyHtml:"unused", bodyFetched:true,
        attachments:[{name:"plan.pdf",mime:"application/pdf",sizeBytes:"80"},
          {name:"<img src=https://example.invalid>",mime:"text/plain",sizeBytes:"9007199254740993"}] };
    }
    return rows.slice(args[2], args[2]+args[1]);
  });
  await tick();
  assert.equal(ui.messages.children.length, 2);
  assert.equal(ui.previous.disabled, true);
  assert.equal(ui.next.disabled, false);
  await ui.next.onclick();
  assert.equal(ui.messages.children.length, 1);
  assert.equal(ui.next.disabled, true);
  const third = ui.messages.children[0].children[0];
  await third.onclick();
  assert.equal(ui.reader.hidden,false);
  assert.equal(ui.body.textContent,"<img>\ntext");
  assert.equal(ui.attachments.textContent,"plan.pdf · application/pdf · 80 B\n<img src=https://example.invalid> · text/plain · 9007199254740993 B");
  assert.equal(ui.attachments.children.length,0);
  ui.back.onclick();
  assert.equal(ui.messages.hidden,false);
  assert.equal(ui.messages.children[0].children[0].textContent,"3");
  await ui.previous.onclick();
  assert.equal(ui.messages.children[0].children[0].textContent,"1");
});

test("a late detail cannot reopen or populate the previous folder", async () => {
  let finish;
  const row = {accountId:"c",id:"1",subject:"A"};
  const ui = setup(async (_, {request}) => {
    if (request.method === "ListMailboxes") return [];
    if (request.method === "GetOfflineEmail") return new Promise((resolve) => { finish=resolve; });
    return [row];
  });
  await tick();
  const pending = ui.messages.children[0].children[0].onclick();
  await ui.unread.onclick();
  finish({...row,bodyFetched:true,bodyText:"stale"});
  await pending;
  assert.equal(ui.reader.hidden,true);
  assert.equal(ui.body.textContent,"");
  assert.equal(ui.messages.hidden,false);
});

test("uncached bodies stay offline, reads never mark or fetch", async () => {
  const requests = [];
  const item = { accountId:"c",id:"x",subject:"test",preview:"summary" };
  const ui = setup(async (_, {request}) => {
    requests.push(request.method);
    if (request.method === "ListMailboxes") return [];
    if (request.method === "GetOfflineEmail") return { ...item, bodyFetched:false, bodyHtml:"<p>hidden</p>" };
    return [item];
  });
  await tick();
  await ui.messages.children[0].children[0].onclick();
  assert.match(ui.body.textContent, /未缓存.*\nsummary/);
  assert.deepEqual(requests,["ListMailboxes","ListMailboxes","ListUnified","GetOfflineEmail"]);
});

test("offline document reports readiness, sends no hide event when visible, then leaves", async () => {
  const calls = [];
  const lifecycle = {};
  setup(async (_, {request}) => {
    calls.push(JSON.parse(JSON.stringify(request)));
    return null;
  }, lifecycle);
  await tick();
  assert.deepEqual(calls[0], {method:"ReportPageLoad",args:["reload","tauri://localhost/"]});
  lifecycle.document.hidden = false;
  lifecycle.visibilitychange();
  assert.equal(calls.some(({method}) => method === "OfflinePageHidden"), false);
  lifecycle.document.hidden = true;
  lifecycle.visibilitychange();
  lifecycle.pagehide();
  assert.deepEqual(calls.slice(-2), [
    {method:"OfflinePageHidden",args:[]},
    {method:"ReportPageLeave",args:["tauri://localhost/"]},
  ]);
});

test("thread reader uses the packaged bridge, ignores sibling accounts and opens a scoped member", async () => {
  const calls = [];
  const anchor = { accountId: "c", id: "1", threadId: "t", subject: "Original" };
  const member = { accountId: "c", id: "2", threadId: "t", subject: "<b>Reply</b>" };
  const ui = setup(async (_, {request}) => {
    calls.push(JSON.parse(JSON.stringify(request)));
    if (request.method === "ListUnified") return [anchor];
    if (request.method === "GetOfflineEmail") {
      const selected = request.args[1] === "2" ? member : anchor;
      return {...selected, bodyText:selected.subject, bodyFetched:true};
    }
    if (request.method === "ThreadEmails") {
      return [anchor, {...member, accountId:"s2~c"}, {...member, threadId:"other"}, member];
    }
    return [];
  }, undefined, true);
  await tick();
  await ui.messages.children[0].children[0].onclick();
  await ui["thread-toggle"].onclick();
  assert.deepEqual(calls.at(-1), {method:"ThreadEmails",args:["c","1"]});
  assert.equal(ui["thread-members"].children.length, 2);
  assert.equal(ui["thread-members"].children[1].children[0].textContent, "<b>Reply</b>");
  await ui["thread-members"].children[1].children[0].onclick();
  assert.deepEqual(calls.at(-1), {method:"GetOfflineEmail",args:["c","2"]});
  assert.equal(ui.body.textContent, "<b>Reply</b>");
});

test("a stale thread response cannot replace a later folder view", async () => {
  let finish;
  const anchor = { accountId: "c", id: "1", threadId: "t", subject: "Original" };
  const ui = setup(async (_, {request}) => {
    if (request.method === "ListUnified") return [anchor];
    if (request.method === "GetOfflineEmail") return {...anchor, bodyText:"demo",bodyFetched:true};
    if (request.method === "ThreadEmails") return new Promise((resolve) => { finish = resolve; });
    return [];
  }, undefined, true);
  await tick();
  await ui.messages.children[0].children[0].onclick();
  const pending = ui["thread-toggle"].onclick();
  await ui.unread.onclick();
  finish([anchor]);
  await pending;
  assert.equal(ui.reader.hidden, true);
  assert.equal(ui["thread-members"].children.length, 0);
});
