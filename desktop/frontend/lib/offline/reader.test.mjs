import assert from "node:assert/strict";
import { test } from "node:test";
import { createOfflineNavigation, createOfflineReader, orderOfflineMailboxes } from "./reader.ts";

test("only isolated fixture handshake and account-scoped folder/reader requests", async () => {
  const c = {accountId:"c",id:"1",threadId:"t",subject:"a",preview:"cache",receivedAt:"2026-01-01"};
  const s = {...c, accountId:"s2~c"};
  const seen = [];
  const replies = {
    OfflineFixtureStatus:{mode:"synthetic-read-only"}, ListAccounts:[{id:"c",name:"Demo"}],
    ListMailboxes:[{id:"in",parentId:"",kind:"inbox",name:"INBOX",totalEmails:3,unreadEmails:2}], ListEmails:[c], ListUnified:[c,s],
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

test("search stays in selected folder or unified inbox, never a general request", async () => {
  const seen = [];
  let accountId = "s2~c";
  const row = {id:"1",threadId:"t",subject:"invoice",preview:"",receivedAt:""};
  const reader = createOfflineReader(async (_, {request}) => {
    seen.push(request);
    if (request.method === "OfflineFixtureStatus") return {mode:"synthetic-read-only"};
    return Array.from({length:26}, () => ({...row,accountId}));
  });
  await reader.ready();
  const folder = {accountId:"s2~c",id:"in"};
  const found = await reader.search(folder, "  invoice  ");
  assert.equal(found.rows.length,25);
  assert.equal(found.limited,true);
  assert.deepEqual(seen.at(-1), {method:"SearchCurrent",args:{
    target:{kind:"folder",accountId:"s2~c",mailboxId:"in"},query:"invoice",
  }});
  accountId = "c";
  await assert.rejects(reader.search(folder,"invoice"),/mismatched mailbox account/);
  await reader.search(null,"invoice");
  assert.deepEqual(seen.at(-1), {method:"SearchCurrent",args:{target:{kind:"inbox"},query:"invoice"}});
  await assert.rejects(reader.search(null,"  "),/1003/);
  await assert.rejects(reader.search(null,"字".repeat(129)),/1003/);
  reader.close();
  await assert.rejects(reader.search(null,"invoice"),/1001/);
});

test("offline tree retains legacy role order, hierarchy, labels and badge policy", () => {
  const node = (id, name, extra = {}) =>
    ({id, name, parentId:"", kind:"", totalEmails:9, unreadEmails:2, ...extra});
  const orphan = node("orphan","B", {parentId:"not-subscribed"});
  assert.deepEqual(orderOfflineMailboxes([
    orphan,
    node("draft","Server drafts", {kind:"drafts",totalEmails:7,unreadEmails:0}),
    node("sent","Sent", {kind:"sent"}),
    node("root","A"),
    node("child","Child", {parentId:"root",unreadEmails:0}),
    node("in","Server Inbox", {kind:"inbox"}),
    node("cycle","Cycle", {parentId:"cycle"}),
  ]),[
    {id:"in",label:"收件箱",depth:0,count:2,countKind:"unread"},
    {id:"draft",label:"草稿",depth:0,count:7,countKind:"drafts"},
    {id:"sent",label:"已发送",depth:0,count:2,countKind:"unread"},
    {id:"root",label:"A",depth:0,count:2,countKind:"unread"},
    {id:"child",label:"Child",depth:1,count:0,countKind:"unread"},
    {id:"orphan",label:"B",depth:0,count:2,countKind:"unread"},
  ]);
  assert.throws(() => orderOfflineMailboxes([orphan,orphan]),/duplicate/);
  assert.throws(() => orderOfflineMailboxes([node("a","A",{unreadEmails:-1})]),/invalid/);
  assert.deepEqual(orderOfflineMailboxes(null),[]);
});

test("built-in local views keep the same scope when switching from list to search", async () => {
  const seen = [];
  const reader = createOfflineReader(async (_, {request}) => {
    seen.push(request);
    if (request.method === "OfflineFixtureStatus") return {mode:"synthetic-read-only"};
    return null;
  });
  await reader.ready();
  await reader.page(null,25,"unread");
  assert.deepEqual(seen.at(-1),{method:"ListUnified",args:["unread",26,25]});
  await reader.search(null,"hello","unread");
  assert.deepEqual(seen.at(-1),{method:"SearchCurrent",args:{target:{kind:"unified",view:"unread"},query:"hello"}});
  await assert.rejects(reader.page(null,0,"inbox@c"),/1003/);
  await assert.rejects(reader.search(null,"hello","smart:blue"),/1003/);
  const folder = {accountId:"c",id:"in"};
  await reader.page(folder,0);
  assert.deepEqual(seen.at(-1),{method:"ListEmails",args:["c","in",26,0]});
});

test("saved folder browsing and search stay bounded, projected, and local", async () => {
  const id = "0123456789abcdef";
  const calls = [];
  const reader = createOfflineReader(async (_, {request}) => {
    calls.push(request);
    if (request.method === "OfflineFixtureStatus") return {mode:"synthetic-read-only"};
    if (request.method === "ListOfflineSavedFolders") return [{id,name:"工作",private:"discard"}];
    return Array.from({length:26}, () => ({id:"same-id",accountId:"c"}));
  });
  await reader.ready();
  assert.deepEqual(await reader.savedFolders(),[{id,name:"工作"}]);
  assert.equal((await reader.savedMessages(id,"")).rows.length,25);
  assert.deepEqual(calls.at(-1),{method:"ListOfflineSavedMessages",args:[id]});
  assert.equal((await reader.savedMessages(id,"   a   ")).limited,true);
  assert.deepEqual(calls.at(-1),{method:"SearchCurrent",args:{target:{kind:"saved",id},query:"a"}});
  await assert.rejects(reader.savedMessages(id+"@c","a"),/1003/);
  reader.close();
  await assert.rejects(reader.savedFolders(),/1001/);
});

test("offline return positions are account-scoped and keep identities only", () => {
  const nav = createOfflineNavigation();
  const c = {type:"folder",folder:{accountId:"c",id:"in"}};
  const shared = {type:"folder",folder:{accountId:"s2~c",id:"in"}};
  const saved = {type:"saved",saved:{id:"0123456789abcdef",name:"Example"}};
  nav.remember(c,25,{accountId:"c",id:"1",subject:"Never retain"});
  nav.remember(shared,50,{accountId:"s2~c",id:"1"});
  nav.remember(saved,175,null);
  assert.deepEqual(nav.position(c), {offset:25,anchor:{accountId:"c",id:"1"}});
  assert.deepEqual(nav.position(shared), {offset:50,anchor:{accountId:"s2~c",id:"1"}});
  assert.deepEqual(nav.position(saved), {offset:175,anchor:null});
  assert.deepEqual(createOfflineNavigation().position(c), {offset:0,anchor:null});
  nav.remember(c,25,null);
  assert.deepEqual(nav.position(c), {offset:25,anchor:null});
});

test("paged saved search keeps its exact ID and rejects out-of-contract windows", async () => {
  const id = "0123456789abcdef";
  const seen = [];
  const reader = createOfflineReader(async (_, {request}) => {
    seen.push(request);
    if (request.method === "OfflineFixtureStatus") return {mode:"synthetic-read-only"};
    return {rows:[],more:false,capped:true};
  });
  await reader.ready();
  await assert.rejects(reader.savedPage(id,"q",200),/1003/);
  await assert.rejects(reader.savedPage(id,"q",1),/1003/);
  await assert.rejects(reader.savedPage(id,"q",0),/1003/);
  assert.deepEqual(await reader.savedPage(id," q ",175),{rows:[],more:false,limited:true});
  assert.deepEqual(seen.at(-1),{method:"PageOfflineSaved",args:{id,query:"q",offset:175}});
  reader.close();
  await assert.rejects(reader.savedPage(id,"q",175),/1001/);
});
