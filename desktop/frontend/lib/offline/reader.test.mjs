import assert from "node:assert/strict";
import { test } from "node:test";
import { createOfflineReader } from "./reader.ts";

test("only isolated fixture handshake and account-scoped folder/reader requests", async () => {
  const c = {accountId:"c",id:"1",threadId:"t",subject:"a",preview:"cache",receivedAt:"2026-01-01"};
  const s = {...c, accountId:"s2~c"};
  const seen = [];
  const replies = {
    OfflineFixtureStatus:{mode:"synthetic-read-only"}, ListAccounts:[{id:"c",name:"Demo"}],
    ListMailboxes:[{id:"in"}], ListEmails:[c], ListUnified:[c,s],
    GetOfflineEmail:{...c,sender:"Demo",attachments:[],bodyFetched:false,bodyText:"",bodyHtml:"<img>",attachmentHandle:"ignored"},
    ThreadEmails:[c,s,{...c,id:"2",threadId:"other"}],
  };
  const reader = createOfflineReader(async (cmd, {request}) => {
    assert.equal(cmd,"mail_preview"); seen.push(request);
    assert.ok(Object.hasOwn(replies,request.method)); return replies[request.method];
  });
  await reader.ready();
  await reader.accounts(); await reader.mailboxes("c");
  await reader.page(null,0); await reader.page({accountId:"c",id:"in"},25);
  assert.deepEqual(seen.at(-1),{method:"ListEmails",args:["c","in",26,25]});
  const detail = await reader.detail(c);
  assert.deepEqual(seen.at(-1),{method:"GetOfflineEmail",args:["c","1"]});
  assert.equal(detail.preview,"cache");
  assert.equal(detail.bodyFetched,false);
  assert.equal("bodyHtml" in detail,false);
  assert.equal("attachmentHandle" in detail,false);
  assert.deepEqual(await reader.thread(detail),[c]);
  await assert.rejects(reader.detail(s),/1007/);
});

test("missing synthetic marker and crossed account fail closed", async () => {
  const untrusted = createOfflineReader(async () => ({configured:true}));
  await assert.rejects(untrusted.ready(),/1001/);
  await assert.rejects(untrusted.accounts(),/1001/);
  const r = createOfflineReader(async (_, {request}) =>
    request.method === "OfflineFixtureStatus" ? {mode:"synthetic-read-only"} : [{accountId:"other"}]);
  await r.ready();
  await assert.rejects(r.page({accountId:"c",id:"in"},0),/mismatched/);
  await assert.rejects(r.page(null,-1),/invalid page/);
});

test("projected attachments preserve size and never retain handles or stale bodies", async () => {
  const header = {accountId:"c",id:"1",threadId:"t",receivedAt:"2026-01-01"};
  const a = {name:"invoice", mime:"application/pdf",sizeBytes:"9007199254740993"};
  const value = {...header, subject:"example", sender:"Demo", bodyFetched:true,
    bodyText:"sample", attachments:[{...a,blobId:"ignored"}]};
  const reader = createOfflineReader(async (_, {request}) =>
    request.method === "OfflineFixtureStatus" ? {mode:"synthetic-read-only"} : value);
  await reader.ready();
  assert.deepEqual((await reader.detail(header)).attachments,[a]);
  value.bodyFetched = false;
  assert.equal((await reader.detail(header)).bodyText,"");
  assert.deepEqual((await reader.detail(header)).attachments,[]);
  value.threadId = "other";
  await assert.rejects(reader.detail(header), /invalid offline detail/);
});

test("one handshake and a departed document cannot accept late replies or reopen", async () => {
  const calls = [];
  let release;
  const reader = createOfflineReader(async (_, {request}) => {
    calls.push(request.method);
    if (request.method === "OfflineFixtureStatus") return {mode:"synthetic-read-only"};
    return new Promise(resolve => { release = resolve; });
  });
  await assert.rejects(reader.accounts(), /1001/);
  await Promise.all([reader.ready(), reader.ready()]);
  const pending = reader.accounts();
  reader.close();
  release([{id:"c",name:"Late sample"}]);
  await assert.rejects(pending, /1001/);
  await assert.rejects(reader.ready(), /1001/);
  await assert.rejects(reader.accounts(), /1001/);
  assert.deepEqual(calls, ["OfflineFixtureStatus", "ListAccounts"]);
});

test("paging matches the restricted host's upper bound", async () => {
  const calls = [];
  const header = {accountId:"c",id:"1",threadId:"",subject:"a",preview:"a",receivedAt:""};
  const reader = createOfflineReader(async (_, {request}) => {
    calls.push(request.method);
    return request.method === "OfflineFixtureStatus" ?
      {mode:"synthetic-read-only"} : Array.from({length:26}, () => header);
  });
  await reader.ready();
  const page = await reader.page(null,10_000);
  assert.equal(page.rows.length,25);
  assert.equal(page.more,false);
  await assert.rejects(reader.page(null,10_025), /1003/);
  await assert.rejects(reader.page(null,3), /1003/);
  assert.deepEqual(calls, ["OfflineFixtureStatus", "ListUnified"]);
});
