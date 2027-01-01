import test from "node:test";
import assert from "node:assert/strict";
import { planOpenEmail } from "./open-email.ts";

const personal = [
  { id: "p-inbox", kind: "inbox" },
  { id: "p-archive", kind: "archive" },
];
const shared = [
  { id: "s-inbox", kind: "inbox" },
  { id: "s-sent", kind: "sent" },
];
const folder = (accountId, mailboxId, searching = false) => ({ unified: "", accountId, mailboxId, searching });
const unified = (view, searching = false) => ({ unified: view, accountId: "p", mailboxId: "p-inbox", searching });

test("cold start: the default unified view landed while locating, the mail is in a shared account", () => {
  // 回归: 旧实现拿发起时的空状态判断, 只换了账号、文件夹沿用默认视图的个人收件箱, 列表为空。
  const plan = planOpenEmail({
    view: unified("inbox"),
    accountId: "s",
    listed: false,
    loaded: 0,
    location: { mailboxId: "s-inbox", index: 3 },
    mailboxes: shared,
  });
  assert.deepEqual(plan, { kind: "switch", accountId: "s", mailboxId: "s-inbox", index: 3 });
});

test("never pairs an account with another account's folder when its folders are unknown", () => {
  const plan = planOpenEmail({
    view: folder("p", "p-inbox"),
    accountId: "s",
    listed: false,
    loaded: 50,
    location: { mailboxId: "s-inbox", index: 0 },
    mailboxes: [],
  });
  assert.deepEqual(plan, { kind: "select" });
});

test("already listed in the unified view: stay", () => {
  const plan = planOpenEmail({
    view: unified("unread"),
    accountId: "s",
    listed: true,
    loaded: 20,
    location: null,
    mailboxes: shared,
  });
  assert.deepEqual(plan, { kind: "select" });
});

test("unified search results are left for the mail's folder", () => {
  const plan = planOpenEmail({
    view: unified("inbox", true),
    accountId: "p",
    listed: true,
    loaded: 20,
    location: { mailboxId: "p-archive", index: 120 },
    mailboxes: personal,
  });
  assert.deepEqual(plan, { kind: "switch", accountId: "p", mailboxId: "p-archive", index: 120 });
});

test("another folder of the same account", () => {
  const plan = planOpenEmail({
    view: folder("p", "p-inbox"),
    accountId: "p",
    listed: false,
    loaded: 50,
    location: { mailboxId: "p-archive", index: 7 },
    mailboxes: personal,
  });
  assert.deepEqual(plan, { kind: "switch", accountId: "p", mailboxId: "p-archive", index: 7 });
});

test("current folder: select, load deeper, or leave the search first", () => {
  const base = { accountId: "p", mailboxes: personal, location: { mailboxId: "p-inbox", index: 80 } };
  assert.deepEqual(planOpenEmail({ ...base, view: folder("p", "p-inbox"), listed: true, loaded: 100 }), { kind: "select" });
  assert.deepEqual(planOpenEmail({ ...base, view: folder("p", "p-inbox"), listed: false, loaded: 50 }), { kind: "load", index: 80 });
  assert.deepEqual(planOpenEmail({ ...base, view: folder("p", "p-inbox", true), listed: true, loaded: 5 }), {
    kind: "exit-search",
    index: 80,
  });
});

test("locating failed: stay in the account's open folder, otherwise go to its inbox", () => {
  assert.deepEqual(
    planOpenEmail({ view: folder("p", "p-archive"), accountId: "p", listed: false, loaded: 10, location: null, mailboxes: personal }),
    { kind: "select" },
  );
  assert.deepEqual(
    planOpenEmail({ view: unified("inbox"), accountId: "s", listed: false, loaded: 10, location: null, mailboxes: shared }),
    { kind: "switch", accountId: "s", mailboxId: "s-inbox", index: 0 },
  );
});

test("a located folder missing from the list falls back to the inbox", () => {
  const plan = planOpenEmail({
    view: folder("s", "s-sent"),
    accountId: "s",
    listed: false,
    loaded: 10,
    location: { mailboxId: "gone", index: 2 },
    mailboxes: shared,
  });
  assert.deepEqual(plan, { kind: "switch", accountId: "s", mailboxId: "s-inbox", index: 2 });
});

test("phone: inbox mail opens over the all-accounts inbox, never leaves the list in one account", () => {
  const base = { accountId: "s", listed: false, loaded: 50, mailboxes: shared, unifiedHome: true };
  const inInbox = { mailboxId: "s-inbox", index: 3 };
  for (const view of [unified("inbox"), unified("unread"), unified("inbox", true), folder("s", "s-inbox"), folder("p", "p-archive")]) {
    assert.deepEqual(planOpenEmail({ ...base, view, location: inInbox }), { kind: "home" });
  }
  // 定位失败 (离线) 按收件箱算。
  assert.deepEqual(planOpenEmail({ ...base, view: unified("inbox"), location: null }), { kind: "home" });
  // 不在收件箱里的照旧切到它所在的文件夹; 已经列出的不动。
  assert.deepEqual(planOpenEmail({ ...base, view: unified("inbox"), location: { mailboxId: "s-sent", index: 1 } }), {
    kind: "switch", accountId: "s", mailboxId: "s-sent", index: 1,
  });
  assert.deepEqual(planOpenEmail({ ...base, view: unified("unread"), listed: true, location: inInbox }), { kind: "select" });
});
