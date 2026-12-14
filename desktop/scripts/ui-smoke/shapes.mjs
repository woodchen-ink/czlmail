// 调界面读数据用的方法, 把返回的 JSON 与 frontend/wailsjs/go/models.ts (Wails 按 Go 结构体生成) 逐字段比对。
// 缺字段、多字段、标量类型不对算问题; 数组 / 对象为 null 与 Go 的 nil 切片、nil map 序列化一致, 只记为备注。

import fs from "node:fs";

/// 冒烟数据里的账号与对象 (fake_server.rs)。
const CALLS = [
  ["GetAIConfig", []], ["GetAccountLooks", []], ["GetContact", ["a1", "c1"]], ["GetEmail", ["a1", "att1"]],
  ["GetEmail", ["a1", "cid1"]], ["GetEvent", ["a1", "ev3"]], ["GetEvent", ["a1", "task1"]], ["GetFavoriteFolders", []],
  ["GetFilters", ["a1"]], ["GetHeaderInfo", ["a1", "html1"]], ["GetImageCacheSize", []], ["GetIntegrationStatus", []],
  ["GetInvite", ["a1", "invite1"]], ["GetJournalConfig", ["a1"]], ["GetMCPStatus", []], ["GetMailSyncStatus", []],
  ["GetMessageTags", []], ["GetNoteConfig", []], ["GetSessionStatus", []], ["GetSettings", []], ["GetSignInSync", []],
  ["GetSmartFolders", []], ["GetSpellcheckSettings", []], ["GetUnreadFolders", []], ["GetUnreadTotal", []],
  ["GetVacation", ["a1"]], ["GetVersion", []], ["IsSenderTrusted", ["a1", "news@example.test"]], ["ListAccounts", []],
  ["ListAddressBooks", []], ["ListCalendars", []], ["ListComposeIdentities", ["a1"]], ["ListContacts", ["", "", ""]],
  ["ListEmails", ["a1", "inbox", 0, 50]], ["ListFiles", ["a1", ""]], ["ListIdentities", ["a1"]], ["ListLabels", ["a1"]],
  ["ListLibrarySignatures", []], ["ListMailboxes", ["a1"]], ["ListNoteVaults", []], ["ListScheduledSends", ["a1"]],
  ["ListSignIns", []], ["ListSignatures", []], ["ListSigningCertificates", []], ["ListTasks", []], ["ListTemplates", []],
  ["ListTodoEmails", []], ["ListTrustedSenders", ["a1"]], ["ListUnified", ["inbox", 0, 50]], ["ListUnified", ["unread", 0, 50]],
  ["LoadListHeaders", ["a1", "html1"]], ["LocateEmail", ["a1", "fill6", "inbox"]], ["OwnAddresses", []],
  ["SearchDirectory", ["ali"]], ["SearchEmailsScoped", [{}, "kickoff", 50]], ["SearchEmailsScopedOnServer", [{}, "kickoff", 50]],
  ["SearchFiles", ["a1", "pixel"]], ["SearchRecipients", ["ali"]], ["EmailsWith", [["alice@example.test"], "", 0, 20]],
  ["EmailPlacements", ["a1", ["fill6", "conv1"]]], ["ListEvents", [rfc3339(-20), rfc3339(40)]],
];

/// 与 Go 版一致、models.ts 写得不准的地方: [匹配, 说明]。
const KNOWN = [
  [/^GetFilters\(.*\.conditions\[\d+\]\.value: string, model says string\[\]$/, "Go 的 sieve.StringOrArr 只有一个值时写成字符串"],
];

function rfc3339(days) {
  const d = new Date(Date.now() + days * 86400000);
  return d.toISOString().replace(/\.\d+Z$/, "Z");
}

function parseModels(text) {
  const classes = {};
  let ns = "";
  let cur = null;
  for (const line of text.split("\n")) {
    let m;
    if ((m = line.match(/^export namespace (\w+)/))) ns = m[1];
    else if ((m = line.match(/^\s*export class (\w+)/))) classes[`${ns}.${m[1]}`] = cur = {};
    else if (cur && (m = line.match(/^\s{4,}(\w+)(\??): ([^;]+);$/))) cur[m[1]] = { opt: m[2] === "?", type: m[3].trim(), ns };
    else if (cur && /static createFrom|constructor/.test(line)) cur = null;
  }
  return classes;
}

export async function checkShapes(page, desktop) {
  const classes = parseModels(fs.readFileSync(`${desktop}/frontend/wailsjs/go/models.ts`, "utf8"));
  const appd = fs.readFileSync(`${desktop}/frontend/wailsjs/go/main/App.d.ts`, "utf8");
  const ret = {};
  for (const m of appd.matchAll(/export function (\w+)\([^)]*\):Promise<(.+)>;/g)) ret[m[1]] = m[2];

  const vaults = await page.evaluate(() => window.go.main.App.ListNoteVaults());
  const calls = [...CALLS];
  if (vaults?.[0]) calls.push(["ListNotes", [vaults[0].id, "", "", false]], ["ListNoteProblems", [vaults[0].id]]);
  const results = await page.evaluate(async (calls) => {
    const out = [];
    for (const [name, args] of calls) {
      try {
        out.push({ name, args, ok: await window.go.main.App[name](...args) });
      } catch (e) {
        out.push({ name, args, err: String(e) });
      }
    }
    return out;
  }, calls);

  const problems = [];
  const notes = [];
  const resolve = (type, ns) => (classes[type] ? type : classes[`${ns}.${type}`] ? `${ns}.${type}` : null);
  function check(v, type, ns, at) {
    let m;
    if (type === "any") return;
    if ((m = type.match(/^Array<(.+)>$/)) || (m = type.match(/^(.+)\[\]$/))) {
      if (v === null) return void notes.push(`${at}: null (${type})`);
      if (!Array.isArray(v)) return void problems.push(`${at}: ${typeof v}, model says ${type}`);
      return v.slice(0, 5).forEach((x, i) => check(x, m[1], ns, `${at}[${i}]`));
    }
    if ((m = type.match(/^Record<string, (.+)>$/)) || (m = type.match(/^\{\[key: string\]: (.+)\}$/))) {
      if (v === null) return void notes.push(`${at}: null (${type})`);
      if (typeof v !== "object" || Array.isArray(v)) return void problems.push(`${at}: ${typeof v}, model says ${type}`);
      return Object.entries(v).slice(0, 5).forEach(([k, x]) => check(x, m[1], ns, `${at}.${k}`));
    }
    if (["string", "number", "boolean"].includes(type)) {
      if (typeof v !== type) problems.push(`${at}: ${v === null ? "null" : typeof v}, model says ${type}`);
      return;
    }
    const cls = resolve(type, ns);
    if (!cls) return void problems.push(`${at}: unknown model type ${type}`);
    // Go 的指针为 nil 时是 null (没有邀请、没有待装的更新)。
    if (v === null) return void notes.push(`${at}: null (${cls})`);
    if (typeof v !== "object") return void problems.push(`${at}: ${typeof v}, model says ${cls}`);
    for (const [k, f] of Object.entries(classes[cls])) {
      if (!(k in v)) {
        if (!f.opt) problems.push(`${at}.${k}: missing (${cls})`);
      } else if (v[k] === null && f.opt) {
        notes.push(`${at}.${k}: null on an optional (pointer) field (${cls})`);
      } else check(v[k], f.type, f.ns, `${at}.${k}`);
    }
    for (const k of Object.keys(v)) if (!(k in classes[cls])) problems.push(`${at}.${k}: not in the model (${cls})`);
  }
  for (const r of results) {
    const at = `${r.name}(${JSON.stringify(r.args).slice(1, -1)})`;
    if (r.err) problems.push(`${at}: ${r.err}`);
    else check(r.ok, ret[r.name] || "any", "main", at);
  }
  const known = (p) => KNOWN.find(([re]) => re.test(p));
  for (const p of problems.filter(known)) notes.push(`${p} — ${known(p)[1]}`);
  return { problems: problems.filter((p) => !known(p)), notes };
}
