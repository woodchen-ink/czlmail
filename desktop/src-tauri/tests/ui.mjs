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
  const nodes = Object.fromEntries(["all","unread","personal","shared","heading","messages","status","paging","reader","previous","next","back","subject","sender","body","attachments"].map((key) => [key,element()]));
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
    if (method === "GetEmail") {
      assert.deepEqual([...args],["s2~c","3"]);
      return { ...rows[2], bodyText:"<img>\ntext", bodyHtml:"unused", bodyFetched:true,
        attachments:[{name:"plan.pdf"},{name:"inline.png",cid:"x"}] };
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
  assert.equal(ui.attachments.textContent,"plan.pdf");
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
    if (request.method === "GetEmail") return new Promise((resolve) => { finish=resolve; });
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
    if (request.method === "GetEmail") return { ...item, bodyFetched:false, bodyHtml:"<p>hidden</p>" };
    return [item];
  });
  await tick();
  await ui.messages.children[0].children[0].onclick();
  assert.match(ui.body.textContent, /未缓存.*\nsummary/);
  assert.deepEqual(requests,["ListMailboxes","ListMailboxes","ListUnified","GetEmail"]);
});
