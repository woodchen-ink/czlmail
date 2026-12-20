// 界面冒烟测试: 起假 JMAP 服务器与一个开发实例的桌面端, 经 CDP 像用户一样把主要界面走一遍,
// 每一步核对界面与服务器上的结果。用法见同目录 README.md。
//
// 只结束自己启动的进程 (按 PID); 数据都在开发实例 CZLMAIL_INSTANCE 的目录里, 结束时用 `czlmail purge` 删掉。

import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";
import { chromium } from "playwright-core";
import { startFakeAI, TRANSLATED_PREFIX, SUMMARY } from "./fake-ai.mjs";
import { checkShapes } from "./shapes.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.resolve(here, "../..");
const args = Object.fromEntries(
  process.argv.slice(2).map((a) => {
    const [k, v] = a.replace(/^--/, "").split("=");
    return [k, v ?? "1"];
  }),
);
const INSTANCE = args.instance || "uismoke";
const PORT = Number(args.port || 9339);
const OUT = path.resolve(args.out || path.join(here, "out"));
const EXE = path.resolve(args.exe || path.join(desktop, "target/debug/czlmail.exe"));
const SERVER = path.resolve(args.server || path.join(desktop, "target/debug/examples/fake_server.exe"));
const KEEP = !!args.keep;
const ONLY = args.only ? new Set(args.only.split(",")) : null;

fs.mkdirSync(OUT, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const appdata = process.env.APPDATA || "";
const dataDir = path.join(appdata, `czlmail-${INSTANCE}`);
const webviewDir = path.join(appdata, `czlmail-${INSTANCE}.exe`);

// ---------- 进程 ----------
const spawned = [];
function kill(proc) {
  if (!proc || proc.exitCode !== null) return;
  try {
    execFileSync("taskkill", ["/PID", String(proc.pid), "/F"], { stdio: "ignore" });
  } catch {}
}
async function startServer() {
  const proc = spawn(SERVER, [], { stdio: ["ignore", "pipe", "pipe"] });
  spawned.push(proc);
  const line = await new Promise((resolve, reject) => {
    let buf = "";
    proc.stdout.on("data", (d) => {
      buf += d;
      const i = buf.indexOf("\n");
      if (i >= 0) resolve(buf.slice(0, i));
    });
    proc.on("exit", (c) => reject(new Error("fake server exited " + c)));
    setTimeout(() => reject(new Error("fake server did not start")), 30000);
  });
  return { proc, ...JSON.parse(line) };
}
function appEnv() {
  return {
    ...process.env,
    CZLMAIL_INSTANCE: INSTANCE,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${PORT}`,
  };
}
function startApp() {
  const log = fs.openSync(path.join(OUT, "app.log"), "a");
  const proc = spawn(EXE, [], { env: appEnv(), stdio: ["ignore", log, log] });
  spawned.push(proc);
  return proc;
}
async function connect() {
  for (let i = 0; i < 60; i++) {
    try {
      const browser = await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`);
      for (let j = 0; j < 40; j++) {
        const page = browser.contexts()[0]?.pages().find((p) => p.url().startsWith("http://wails.localhost"));
        if (page) return { browser, page };
        await sleep(250);
      }
      await browser.close().catch(() => {});
    } catch {}
    await sleep(500);
  }
  throw new Error("cannot connect to the WebView over CDP");
}

// ---------- 假服务器上的状态 (相当于另一个客户端) ----------
let srv;
async function jmap(calls) {
  const r = await fetch(srv.url + "/jmap/api", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      authorization: "Basic " + Buffer.from(`${srv.user}:${srv.password}`).toString("base64"),
    },
    body: JSON.stringify({ using: [], methodCalls: calls.map((c, i) => [c[0], c[1], String(i)]) }),
  });
  const j = await r.json();
  return j.methodResponses.map((m) => m[1]);
}
async function serverListAs(user, password, acc, typ) {
  const r = await fetch(srv.url + "/jmap/api", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: "Basic " + Buffer.from(`${user}:${password}`).toString("base64") },
    body: JSON.stringify({ using: [], methodCalls: [[`${typ}/get`, { accountId: acc }, "0"]] }),
  });
  return (await r.json()).methodResponses[0][1].list;
}
async function serverEmail(acc, id) {
  const [res] = await jmap([["Email/get", { accountId: acc, ids: [id] }]]);
  return res.list[0];
}
async function serverList(acc, typ) {
  const [res] = await jmap([[`${typ}/get`, { accountId: acc }]]);
  return res.list;
}
const kw = (e) => Object.keys(e?.keywords || {}).sort().join(",");
const boxes = (e) => Object.keys(e?.mailboxIds || {}).join(",");

// ---------- 界面操作 ----------
let page;
const consoleErrors = [];
function watch(p) {
  p.on("console", (m) => {
    const t = m.text();
    // 头像查不到回 404 与 Go 版相同; 正文 CSP 里的 frame-ancestors 在 meta 里不生效, 也与 Go 版相同。
    if ((m.type() === "error" || m.type() === "warning") && !/frame-ancestors|status of 404|status of 502/.test(t)) consoleErrors.push(t);
  });
  p.on("pageerror", (e) => consoleErrors.push("pageerror: " + e.message));
}
async function click(text, opts = {}) {
  // 模块常驻挂载, 隐藏的模块里也有同名按钮: 只找屏幕上看得见、没被遮住的元素, 用鼠标点。
  // 被提示 (toast) 或动画挡住时等一会儿再找。
  const end = Date.now() + (opts.wait ?? 8000);
  for (;;) {
    const r = await page.evaluate(([text, sel, exact, area]) => {
      const match = (e) => {
        const l = (e.getAttribute("aria-label") || "").trim();
        const t = (e.innerText || "").trim();
        return exact ? l === text || t === text : l.includes(text) || t.includes(text);
      };
      const e = [...document.querySelectorAll(sel)].find((e) => {
        const r = e.getBoundingClientRect();
        if (r.width === 0 || r.height === 0 || r.bottom < 0 || r.top > innerHeight) return false;
        if (area && (r.x < area[0] || r.x > (area[1] < 0 ? innerWidth + area[1] : area[1]))) return false;
        if (area && area[0] < 0 && r.right < innerWidth + area[0]) return false;
        const top = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
        return top && (e === top || e.contains(top) || top.contains(e)) && match(e);
      });
      if (!e) return null;
      const b = e.getBoundingClientRect();
      return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
    }, [text, opts.sel || "button,[role=button],[role=menuitem],[role=tab],[role=option],a", opts.exact ?? true, opts.area || null]);
    if (r) {
      await page.mouse.click(r.x, r.y, { button: opts.button || "left" });
      return;
    }
    if (Date.now() > end) throw new Error(`no visible "${text}"`);
    await sleep(250);
  }
}
/// 邮件侧栏里的条目 (名字后面可能跟着未读数)。
async function sidebar(label) {
  const r = await page.evaluate((label) => {
    const e = [...document.querySelectorAll("button")].find((b) => {
      const r = b.getBoundingClientRect();
      const t = (b.innerText || "").trim();
      return r.width > 0 && r.x < 320 && r.y > 80 && (t === label || (t.startsWith(label) && /^[\s\d]/.test(t.slice(label.length))));
    });
    if (!e) return null;
    const b = e.getBoundingClientRect();
    return { x: b.x + Math.min(40, b.width / 2), y: b.y + b.height / 2 };
  }, label);
  if (!r) throw new Error(`no sidebar item "${label}"`);
  await page.mouse.click(r.x, r.y);
  await sleep(800);
}
/// 阅读栏工具条上的按钮 (列表行上也有同名的悬停按钮)。
async function toolbar(label) {
  const r = await page.evaluate((label) => {
    const e = [...document.querySelectorAll(`button[aria-label="${label}"]`)]
      .map((b) => b.getBoundingClientRect())
      .find((r) => r.y > 0 && r.y < 50 && r.x > innerWidth / 2 - 50);
    return e && { x: e.x + e.width / 2, y: e.y + e.height / 2 };
  }, label);
  if (!r) throw new Error(`no toolbar button "${label}"`);
  await page.mouse.click(r.x, r.y);
}
const toasts = () => page.evaluate(() => [...document.querySelectorAll("[data-sonner-toast]")].map((t) => t.innerText.replace(/\n/g, " ")));
const bodyText = () => page.evaluate(() => document.body.innerText);
const row = (key) => page.locator(`[data-email-key="${key}"]`).first();
const rowKeys = () => page.evaluate(() => [...document.querySelectorAll("[data-email-key]")].map((e) => e.getAttribute("data-email-key")));
async function until(what, fn, ms = 10000) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try {
      last = await fn();
      if (last) return last;
    } catch (e) {
      last = e.message;
    }
    await sleep(250);
  }
  throw new Error(`timed out: ${what} (last: ${JSON.stringify(last)})`);
}
/// 左侧模块栏 (有未读时邮件的标签是「邮件（N 封未读）」)。
async function nav(label) {
  const find = () => page.evaluate((label) => {
    const e = [...document.querySelectorAll("button[aria-label]")].find((b) => {
      const r = b.getBoundingClientRect();
      const l = b.getAttribute("aria-label");
      return r.width > 0 && r.x < 56 && (l === label || l.startsWith(label + "（"));
    });
    if (!e) return null;
    const b = e.getBoundingClientRect();
    return { x: b.x + b.width / 2, y: b.y + b.height / 2, active: e.getAttribute("aria-current") === "page" };
  }, label);
  // 第一下可能只是让正在编辑的输入框失焦: 没切过去就再点一次。
  for (let i = 0; i < 3; i++) {
    const r = await find();
    if (!r) throw new Error(`no module "${label}"`);
    if (r.active) break;
    await page.mouse.click(r.x, r.y);
    await sleep(800);
  }
  if (!(await find())?.active) throw new Error(`module "${label}" did not open`);
}
/// 窗口右上角自绘的最小化 / 最大化 / 关闭 (写信面板也有「关闭」)。
const WINDOW_BUTTON = { area: [-160, -1] };
/// 设置页左侧的分区。
const section = (label) => click(label, { area: [56, 300] });
function bodyFrame() {
  return page.frames().find((f) => f !== page.mainFrame() && f.url() === "about:srcdoc");
}
async function openEmail(key) {
  await row(key).scrollIntoViewIfNeeded();
  await row(key).click();
  await sleep(1500);
}
function check(cond, msg) {
  if (!cond) throw new Error(msg);
}
async function dropFile(name, content, x, y) {
  await page.evaluate(([name, content, x, y]) => {
    const dt = new DataTransfer();
    dt.items.add(new File([content], name, { type: "text/plain" }));
    const target = document.elementFromPoint(x, y);
    const opts = { bubbles: true, cancelable: true, dataTransfer: dt, clientX: x, clientY: y };
    for (const t of ["dragenter", "dragover", "drop"]) target.dispatchEvent(new DragEvent(t, opts));
  }, [name, content, x, y]);
}
function windowState(pid) {
  // 窗口的可见 / 最小化 / 最大化状态, 只在 Windows 上查。
  if (process.platform !== "win32") return null;
  const out = execFileSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(here, "window-state.ps1"), "-procId", String(pid)], { encoding: "utf8" });
  return out.trim();
}

/// 64x64 的纯色 PNG, 作联系人照片。
function writePhoto(file) {
  const crcTable = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
  const crc = (buf) => { let c = 0xffffffff; for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
  const chunk = (type, data) => { const len = Buffer.alloc(4); len.writeUInt32BE(data.length); const td = Buffer.concat([Buffer.from(type), data]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([len, td, c]); };
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(64, 0); ihdr.writeUInt32BE(64, 4); ihdr[8] = 8; ihdr[9] = 2;
  const raw = Buffer.concat(Array.from({ length: 64 }, () => Buffer.concat([Buffer.from([0]), Buffer.alloc(64 * 3, Buffer.from([200, 60, 60]))])));
  fs.writeFileSync(file, Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]));
}

// ---------- 步骤 ----------
const steps = [];
const step = (name, fn) => steps.push({ name, fn });
let app;

step("login-page", async () => {
  await until("login form", () => page.locator("#server").count());
  // 首次引导 (开机自启 / 默认应用) 只弹一次, 记在 localStorage; 冒烟测试不碰这些系统设置。
  await page.evaluate(() => localStorage.setItem("czlmail.onboarded.integration", "1"));
});

step("password-login", async () => {
  await page.fill("#server", srv.url);
  await page.fill("#email", srv.user);
  await page.fill("#password", srv.password);
  await page.click("button[type=submit]");
  await until("inbox rows", async () => (await rowKeys()).includes("a1/html1"), 30000);
  const text = await bodyText();
  check(/全部账号/.test(text) && /共享/.test(text), "sidebar missing unified / shared sections");
  check((await rowKeys()).some((k) => k.startsWith("a2/")), "shared account mail not in unified inbox");
});

step("html-body", async () => {
  await openEmail("a1/html1");
  const f = bodyFrame();
  check(f, "no body iframe");
  const html = await f.evaluate(() => document.body.innerHTML);
  check(/Hello from the newsletter/.test(html), "html body not rendered");
  check(/data-external-href/.test(html), "links not rewritten");
  const iframe = await f.evaluate(() => ({ go: typeof window.go, runtime: typeof window.runtime }));
  check(iframe.go === "undefined" && iframe.runtime === "undefined", `bindings leaked into the body iframe: ${JSON.stringify(iframe)}`);
  const sandbox = await page.evaluate(() => document.querySelector("iframe")?.getAttribute("sandbox"));
  check(sandbox === "allow-scripts", `iframe sandbox = ${sandbox}`);
  check(/退订/.test(await bodyText()), "unsubscribe button missing");
  check(!(await page.locator('button[aria-label="翻译"]').count()), "translate shown without AI configured");
  check(kw(await serverEmail("a1", "html1")).includes("$seen"), "opening did not mark read on the server");
});

step("cid-image", async () => {
  await openEmail("a1/cid1");
  const imgs = await until("cid image", async () => {
    const list = await bodyFrame().evaluate(() => [...document.images].map((i) => ({ w: i.naturalWidth, src: i.src.slice(0, 22) })));
    return list.length && list[0].w > 0 && list;
  });
  check(imgs[0].src.startsWith("data:image/png"), "cid image not delivered as data:");
});

step("remote-image", async () => {
  await openEmail("a1/remote1");
  const blocked = await bodyFrame().evaluate(() => [...document.images].map((i) => i.getAttribute("data-blocked-src")));
  check(blocked[0] === "https://images.invalid/banner.png", "remote image not blocked");
  const reqs = [];
  const on = (r) => r.url().includes("/czl-remote") && reqs.push(r.url());
  page.on("request", on);
  await click("加载图片", { exact: false });
  await until("czl-remote request", () => reqs.length);
  page.off("request", on);
});

step("attachments", async () => {
  await openEmail("a1/att1");
  // 留一张图: 附件图标的颜色与形状只能用眼睛看。
  await page.screenshot({ path: path.join(OUT, "attachments.png") });
  await page.locator('div[role=button][title^="notes.txt"]').click({ button: "right" });
  await click("预览", { sel: "[role=menuitem]" });
  const txt = await until("preview text", () => page.evaluate(() => document.querySelector("[role=dialog] pre")?.innerText));
  check(txt.includes("Meeting notes"), "text attachment preview wrong");
  await page.keyboard.press("Escape");
  const h = await page.evaluate(async () => {
    const r = await fetch("/czl-blob?account=a1&blob=blob-notes-txt&type=text%2Fplain");
    return { s: r.status, csp: r.headers.get("content-security-policy"), nosniff: r.headers.get("x-content-type-options") };
  });
  check(h.s === 200 && /^sandbox/.test(h.csp || "") && h.nosniff === "nosniff", `/czl-blob headers ${JSON.stringify(h)}`);
});

step("otp-chip", async () => {
  check(await row("a1/otp1").getByText("482913").count(), "verification code chip missing");
});

step("invite-banner", async () => {
  await openEmail("a1/invite1");
  await until("invite banner", async () => /Design review/.test(await bodyText()) && /接受/.test(await bodyText()));
});

step("star-unread", async () => {
  await openEmail("a1/fill0");
  await row("a1/fill0").hover();
  await row("a1/fill0").getByRole("button", { name: "取消星标" }).click();
  await until("unflagged on server", async () => !kw(await serverEmail("a1", "fill0")).includes("$flagged"));
  await toolbar("标为未读");
  await until("unread on server", async () => !kw(await serverEmail("a1", "fill0")).includes("$seen"));
});

step("archive-undo", async () => {
  await openEmail("a1/fill0");
  await toolbar("归档");
  await until("archived on server", async () => boxes(await serverEmail("a1", "fill0")) === "archive");
  check(!(await row("a1/fill0").count()), "row still in the inbox list");
  await page.keyboard.press("Control+z");
  await until("back in inbox", async () => boxes(await serverEmail("a1", "fill0")) === "inbox");
  await until("row back", () => row("a1/fill0").count());
});

step("delete-undo", async () => {
  await openEmail("a1/fill1");
  await toolbar("删除");
  await until("trashed on server", async () => boxes(await serverEmail("a1", "fill1")) === "trash");
  await page.keyboard.press("Control+z");
  await until("restored", async () => boxes(await serverEmail("a1", "fill1")) === "inbox");
});

step("move", async () => {
  await openEmail("a1/fill2");
  await toolbar("移动");
  await click("Receipts", { sel: "[role=menuitem]" });
  await until("moved on server", async () => boxes(await serverEmail("a1", "fill2")) === "receipts");
});

step("drag-to-folder", async () => {
  // 展开「文件夹」分组再把一封拖过去。
  if (!(await page.locator("button", { hasText: "Receipts" }).count())) await sidebar("文件夹");
  await row("a1/fill5").scrollIntoViewIfNeeded();
  await row("a1/fill5").dragTo(page.locator("button", { hasText: "Receipts" }).first());
  await until("dragged on server", async () => boxes(await serverEmail("a1", "fill5")) === "receipts");
});

step("push-new-mail", async () => {
  await jmap([["Email/set", {
    accountId: "a1",
    create: { n: {
      mailboxIds: { inbox: true }, subject: "Pushed by smoke", from: [{ name: "Pusher", email: "push@example.test" }],
      to: [{ email: srv.user }], textBody: [{ partId: "1", type: "text/plain" }], bodyValues: { 1: { value: "pushed" } },
    } },
  }]]);
  await until("pushed mail in list", async () => /Pushed by smoke/.test(await bodyText()), 15000);
});

step("search", async () => {
  const box = page.locator('input[placeholder="搜索邮件"]');
  for (const [q, want] of [["kickoff", "a1/conv3"], ["会议纪要", "a1/zh1"], ["482913", "a1/otp1"]]) {
    await box.fill(q);
    await page.keyboard.press("Enter");
    await until(`search ${q}`, async () => (await rowKeys()).includes(want));
  }
  await box.fill("");
  await page.keyboard.press("Escape");
});

step("unified-unread", async () => {
  await sidebar("未读");
  const keys = await until("unread rows", async () => { const k = await rowKeys(); return k.length > 5 && k; });
  check(keys.includes("a2/s0") && keys.includes("a1/alpha1"), "unread view misses shared or sub-folder mail");
  check(!keys.includes("a1/junk1"), "junk in unread view");
  await sidebar("收件箱");
});

step("compose-send", async () => {
  await click("写邮件");
  const to = page.locator('input[placeholder="收件人"]');
  await to.waitFor();
  await to.fill("ali");
  await until("recipient suggestion", async () => /Alice Example/.test(await bodyText()));
  await to.fill("alice@example.test");
  await page.keyboard.press("Enter");
  await page.locator('input[placeholder="主题"]').fill("UI smoke compose");
  await page.locator("[contenteditable=true]:visible").first().click();
  await page.keyboard.type("Hello from the smoke test.");
  const draft = await until("draft on server", async () => (await serverList("a1", "Email")).find((e) => e.subject === "UI smoke compose" && e.mailboxIds.drafts), 15000);
  check(draft.keywords.$draft, "draft without $draft");
  const ed = await page.locator("[contenteditable=true]:visible").first().boundingBox();
  await dropFile("smoke-attach.txt", "attached\n", ed.x + 50, ed.y + 50);
  await until("attachment chip", async () => /smoke-attach\.txt/.test(await bodyText()));
  await until("draft with attachment", async () => (await serverList("a1", "Email")).find((e) => e.subject === "UI smoke compose" && e.attachments?.some((a) => a.name === "smoke-attach.txt")), 15000);
  await page.getByRole("button", { name: "发送" }).last().click();
  const sent = await until("sent on server", async () => (await serverList("a1", "Email")).find((e) => e.subject === "UI smoke compose" && e.mailboxIds.sent), 15000);
  check(sent.from?.[0]?.email === srv.user, "sent mail without From");
  const drafts = (await serverList("a1", "Email")).filter((e) => e.subject === "UI smoke compose" && e.mailboxIds.drafts);
  check(!drafts.length, "draft left behind after sending");
});

step("reply", async () => {
  await sidebar("收件箱");
  await openEmail("a1/conv3");
  await toolbar("回复");
  await page.locator("[contenteditable=true]:visible").first().waitFor();
  check((await page.locator('input[placeholder="主题"]').inputValue()) === "Re: Project kickoff", "reply subject");
  await page.locator("[contenteditable=true]:visible").first().click();
  await page.keyboard.type("Reply from smoke.");
  await page.getByRole("button", { name: "发送" }).last().click();
  const sent = await until("reply sent", async () => (await serverList("a1", "Email")).find((e) => e.mailboxIds.sent && /Reply from smoke/.test(JSON.stringify(e.bodyValues))), 15000);
  check(JSON.stringify(sent.inReplyTo) === JSON.stringify(["conv3@example.test"]), `In-Reply-To ${JSON.stringify(sent.inReplyTo)}`);
});

step("date-groups", async () => {
  await sidebar("收件箱");
  const set = (on) => page.evaluate(async (on) => {
    const app = window.go.main.App;
    await app.SaveSettings({ ...(await app.GetSettings()), listDateGroups: on });
  }, on);
  await set(true);
  try {
    const header = page.locator("[data-mail-list] li.sticky button[aria-expanded]").first();
    await header.waitFor();
    // 吸顶的组标题必须是不透明的底色, 否则滚过的邮件行会从标题下透出来。
    const bg = await header.evaluate((b) => getComputedStyle(b.parentElement).backgroundColor);
    check(!/rgba\(.*,\s*0?\.\d+\)|transparent/.test(bg), `group header background is see-through: ${bg}`);
    const rows = (await rowKeys()).length;
    await header.click();
    await until("group collapsed", async () => (await header.getAttribute("aria-expanded")) === "false" && (await rowKeys()).length < rows);
    await header.click();
    await until("group expanded", async () => (await rowKeys()).length === rows);
    await page.screenshot({ path: path.join(OUT, "date-groups.png") });
  } finally {
    await set(false);
  }
  await until("groups off", async () => (await page.locator("[data-mail-list] li.sticky").count()) === 0);
});

step("popout-draft", async () => {
  const inPane = page.locator('input[placeholder="主题"]:visible');
  const closePane = () => click("关闭", { area: [300, -161] }).catch(() => {});
  // 空白的新邮件开在独立窗口里, 写上主题等它存成草稿。
  await page.evaluate(() => window.go.main.App.OpenWindow("draft", "a1", "", ""));
  const pop = await until("popout window", () => page.context().pages().find((p) => p.url().includes("popout=draft")), 15000);
  const label = new URL(pop.url()).searchParams.get("label");
  const subject = pop.locator('input[placeholder="主题"]');
  await subject.waitFor();
  await subject.fill("UI smoke popout");
  const first = await until("popout draft on server", async () => (await serverList("a1", "Email")).find((e) => e.subject === "UI smoke popout" && e.mailboxIds.drafts), 15000);
  // 主窗口在草稿箱里点开同一封: 把那个窗口置前, 写信面板里不再开一份 (两处各自保存会留下重复的草稿)。
  await sidebar("草稿");
  await until("draft row", async () => (await rowKeys()).includes(`a1/${first.id}`));
  await row(`a1/${first.id}`).click();
  await sleep(1500);
  check((await inPane.count()) === 0, "the draft was opened in the compose pane as well");
  // 再改一次: 草稿换了 id。列表还显示旧 id 的那一行时点它, 同样认得出来 (窗口报的是这封草稿用过的全部 id)。
  await subject.fill("UI smoke popout 2");
  const second = await until("popout draft saved again", async () => (await serverList("a1", "Email")).find((e) => e.subject === "UI smoke popout 2" && e.mailboxIds.drafts), 15000);
  check(second.id !== first.id, "saving did not change the draft id");
  for (const id of [first.id, second.id]) {
    check(await page.evaluate(([label]) => window.go.main.App.FocusWindow(label), [label]), "FocusWindow did not find the window");
    if (!(await rowKeys()).includes(`a1/${id}`)) continue;
    await row(`a1/${id}`).click();
    await sleep(1200);
    check((await inPane.count()) === 0, `draft ${id} was opened in the compose pane while its window is open`);
  }
  // 窗口关掉后, 主窗口照常在写信面板里打开。
  await pop.evaluate(() => window.go.main.App.CloseWindow()).catch(() => {});
  await until("popout closed", () => !page.context().pages().some((p) => p.url().includes("popout=draft")));
  check(!(await page.evaluate(([label]) => window.go.main.App.FocusWindow(label), [label])), "FocusWindow found a closed window");
  await until("draft row after close", async () => (await rowKeys()).includes(`a1/${second.id}`));
  await row(`a1/${second.id}`).click();
  await inPane.waitFor();
  check((await inPane.inputValue()) === "UI smoke popout 2", "draft did not open in the compose pane after the window closed");
  await closePane();
});

step("popout-reply", async () => {
  const inPane = page.locator('input[placeholder="主题"]:visible');
  const replyDraft = async () => (await serverList("a1", "Email")).find((e) => e.subject === "Re: Report with attachments" && e.mailboxIds.drafts);
  // 写一封回复, 存成草稿后挪到独立窗口。
  await sidebar("收件箱");
  await openEmail("a1/att1");
  await toolbar("回复");
  await page.locator("[contenteditable=true]:visible").first().click();
  await page.keyboard.type("Reply kept in a window.");
  await until("reply draft on server", replyDraft, 15000);
  await click("在新窗口中打开", { exact: false });
  const pop = await until("reply window", () => page.context().pages().find((p) => p.url().includes("popout=draft")), 15000);
  await pop.locator('input[placeholder="主题"]').waitFor();
  await until("pane closed", async () => (await inPane.count()) === 0);
  // 主窗口里再点回复: 未发送的回复正开在窗口里, 把它置前, 面板里不再开一份。
  // 先等本地缓存里有这封草稿 (按会话找未发送的回复读的是缓存)。
  await until("reply draft in the local cache", async () => {
    const want = (await replyDraft())?.id;
    const list = await page.evaluate(() => window.go.main.App.ThreadEmails("a1", "att1"));
    return (list || []).some((e) => e.isDraft && e.id === want) && want;
  }, 15000);
  await openEmail("a1/att1");
  await toolbar("回复");
  await sleep(1500);
  check((await inPane.count()) === 0, "the reply draft was opened in the compose pane while its window is open");
  await pop.evaluate(() => window.go.main.App.CloseWindow()).catch(() => {});
  await until("reply window closed", () => !page.context().pages().some((p) => p.url().includes("popout=draft")));
  // 反过来: 回复开在主窗口的写信面板里, 阅读窗口里点回复把主窗口置前, 那个窗口不进写信。
  await toolbar("回复");
  await inPane.waitFor();
  await page.evaluate(() => window.go.main.App.OpenWindow("message", "a1", "att1", ""));
  const reader = await until("message window", () => page.context().pages().find((p) => p.url().includes("popout=message")), 15000);
  const replyButton = reader.locator('button[aria-label="回复"]').first();
  await replyButton.waitFor();
  await sleep(800);
  await replyButton.click();
  await sleep(1500);
  check((await reader.locator('input[placeholder="主题"]').count()) === 0, "the reading window opened the reply that is already open in the main window");
  await reader.evaluate(() => window.go.main.App.CloseWindow()).catch(() => {});
  await until("message window closed", () => !page.context().pages().some((p) => p.url().includes("popout=message")));
  check((await serverList("a1", "Email")).filter((e) => e.subject === "Re: Report with attachments" && e.mailboxIds.drafts).length === 1, "duplicate reply drafts on the server");
  await click("关闭", { area: [300, -161] }).catch(() => {});
});

step("calendar", async () => {
  await nav("日历");
  await until("month view", async () => (await bodyText()).match(/Weekly 1:1/g)?.length >= 3);
  check(/Team sync/.test(await bodyText()) && /Offsite day/.test(await bodyText()), "events missing");
  await click("新建日程", { exact: false });
  await page.locator('input[placeholder="标题"]').fill("Smoke created event");
  // 改开始日期与时刻, 结束跟着移动、时长不变。
  const dates = page.locator('input[data-date-field][placeholder="年-月-日"]:visible');
  const times = page.locator('input[data-date-field][placeholder="00:00"]:visible');
  const shownDay = await dates.nth(0).inputValue();
  await dates.nth(0).fill("2031-04-07");
  await page.keyboard.press("Tab");
  check((await dates.nth(1).inputValue()) === "2031-04-07", `end date ${await dates.nth(1).inputValue()} did not follow the start`);
  await times.nth(0).fill("10:00");
  await page.keyboard.press("Tab");
  await times.nth(1).fill("11:30");
  await page.keyboard.press("Tab");
  await times.nth(0).fill("23:00");
  await page.keyboard.press("Tab");
  check((await dates.nth(1).inputValue()) === "2031-04-08" && (await times.nth(1).inputValue()) === "00:30", `end ${await dates.nth(1).inputValue()} ${await times.nth(1).inputValue()} after moving the start to 23:00`);
  // 回到月视图里看得见的那天, 后面要核对新日程出现在界面上。
  await dates.nth(0).fill(shownDay);
  await page.keyboard.press("Tab");
  await page.locator("button", { hasText: "不重复" }).click();
  await click("每天", { sel: "[role=menuitem],[role=option],[role=menuitemradio]" });
  await click("保存");
  const ev = await until("event on server", async () => (await serverList("a1", "CalendarEvent")).find((e) => e.title === "Smoke created event"));
  check(ev.recurrenceRule?.frequency === "daily", `recurrence ${JSON.stringify(ev.recurrenceRule)}`);
  check(!ev.recurrenceRules, "plural recurrenceRules written (Stalwart rejects it)");
  await until("created event shown", async () => /Smoke created event/.test(await bodyText()));
});

step("todo", async () => {
  await nav("待办");
  await until("tasks", async () => /Submit expense report/.test(await bodyText()));
  const add = page.locator('input[placeholder*="添加任务"]');
  await add.fill("Smoke task");
  await page.keyboard.press("Enter");
  const task = await until("task on server", async () => (await serverList("a1", "CalendarEvent")).find((e) => e.title === "Smoke task"));
  check(task["@type"] === "Task", "task type");
  await until("task row", async () => /Smoke task/.test(await bodyText()));
  // 勾选完成: 新加的在「没有日期」一组, 是最后一个勾选框。
  const boxes = page.locator('button[aria-label="完成"]');
  await boxes.last().click();
  await until("task completed", async () => (await serverList("a1", "CalendarEvent")).find((e) => e.title === "Smoke task")?.progress === "completed");
  await click("看板");
  await page.getByText("Submit expense report").first().dragTo(page.getByText("Book flights").first());
  await until("dragged to in-process", async () => (await serverList("a1", "CalendarEvent")).find((e) => e.id === "task1")?.progress === "in-process");
  await click("列表");
});

step("date-fields", async () => {
  // 日期 / 时间输入框 (components/date-input.tsx): 按界面语言显示与读入, 读不出来时不让保存。
  await nav("待办");
  await page.getByText("Book flights").first().click();
  const date = page.locator('input[data-date-field][placeholder="年-月-日"]:visible');
  const time = page.locator('input[data-date-field][placeholder="00:00"]:visible');
  await until("due date field", () => date.count());
  await date.fill("2031/3/5");
  await page.keyboard.press("Tab");
  check((await date.inputValue()) === "2031-03-05", `date shown as ${await date.inputValue()}`);
  await time.fill("930");
  await page.keyboard.press("Tab");
  check((await time.inputValue()) === "09:30", `time shown as ${await time.inputValue()}`);
  // 月历: 打开后选中的那天是刚输入的日期。
  await click("选择日期");
  await until("picker on the typed month", async () => /2031年3月/.test(await bodyText()));
  await page.screenshot({ path: path.join(OUT, "date-picker.png") });
  await page.keyboard.press("Escape");
  // 读不出的日期: 字段标红并给出提示, 保存被拦下, 服务器上没有变化。
  await date.fill("2031-13-45");
  await click("保存");
  await until("invalid date marked", async () => (await date.getAttribute("aria-invalid")) === "true" && /日期无效/.test(await bodyText()));
  await page.screenshot({ path: path.join(OUT, "date-invalid.png") });
  await sleep(600);
  check(!(await serverList("a1", "CalendarEvent")).find((e) => e.id === "task2")?.due?.startsWith("2031"), "saved with an unreadable date in the field");
  await date.fill("2031-03-06");
  await click("保存");
  const due = await until("due on server", async () => {
    const d = (await serverList("a1", "CalendarEvent")).find((e) => e.id === "task2")?.due;
    return d?.startsWith("2031") && d;
  });
  check(due === "2031-03-06T09:30:00", `due ${due}`);
});

step("contacts", async () => {
  await nav("通讯录");
  await page.getByText("Alice Example").first().click();
  await click("编辑");
  // 文件输入框都是隐藏的, 别的模块 (常驻挂载) 里也可能有: 取编辑栏里那个。
  await until("photo input", () => page.evaluate(() => {
    const input = [...document.querySelectorAll('input[type=file][accept^="image/"]')].find((i) => {
      const r = i.parentElement.getBoundingClientRect();
      return r.width > 0 && r.x > 600;
    });
    input?.setAttribute("data-smoke-photo", "");
    return !!input;
  }));
  await page.locator("input[data-smoke-photo]").setInputFiles(path.join(OUT, "photo.png"));
  await sleep(800);
  await click("保存");
  const card = await until("photo on server", async () => (await serverList("a1", "ContactCard")).find((c) => c.id === "c1" && c.media?.photo));
  check(/^data:image\/jpeg;base64,/.test(card.media.photo.uri), "photo not a JPEG data URI");
  check(card.emails?.e1?.address === "alice@example.test", "edit lost the email");
  await click("新建联系人");
  const vis = page.locator("input:visible");
  await vis.nth(1).fill("Zed");
  await vis.nth(2).fill("Smoke");
  await page.locator("input[type=email]:visible").first().fill("zed@example.test");
  await click("保存");
  await until("new contact on server", async () => (await serverList("a1", "ContactCard")).find((c) => JSON.stringify(c.emails).includes("zed@example.test")));
});

step("files", async () => {
  await nav("文件");
  await until("drive listing", async () => /Documents/.test(await bodyText()) && /pixel\.png/.test(await bodyText()));
  await dropFile("smoke-upload.txt", "drive upload content\n", 900, 400);
  const node = await until("uploaded on server", async () => (await serverList("a1", "FileNode")).find((n) => n.name === "smoke-upload.txt"));
  check(node.blobId, "uploaded node has no blob");
  await page.getByText("Documents").first().dblclick();
  await until("folder opened", async () => /readme\.txt/.test(await bodyText()));
  await page.getByText("readme.txt").first().click({ button: "right" });
  await click("重命名", { sel: "[role=menuitem]" });
  await sleep(400);
  await page.keyboard.press("Control+a");
  await page.keyboard.type("readme-renamed.txt");
  await page.keyboard.press("Enter");
  await until("renamed on server", async () => (await serverList("a1", "FileNode")).find((n) => n.id === "freadme")?.name === "readme-renamed.txt");
});

step("notes", async () => {
  await nav("笔记");
  await click("开始使用笔记");
  await until("vault ready", async () => /选择或新建一篇笔记/.test(await bodyText()), 15000);
  await click("新建笔记", { area: [380, 2000] });
  const ed = page.locator("[contenteditable=true]:visible, .cm-content:visible").first();
  await ed.click();
  await page.keyboard.type("# Smoke note\n\nHello notes from smoke.\n");
  await until("note synced", async () => /已同步/.test(await bodyText()), 30000);
  const md = await until("note on server", async () => (await serverList("a1", "FileNode")).find((n) => /\.md$/.test(n.name)));
  const r = await fetch(`${srv.url}/jmap/download/a1/${md.blobId}/x`, { headers: { authorization: "Basic " + Buffer.from(`${srv.user}:${srv.password}`).toString("base64") } });
  check(/Hello notes from smoke/.test(await r.text()), "note body not uploaded");
});

step("settings", async () => {
  await nav("设置");
  const sections = ["账户", "外观", "通知", "默认应用与启动", "阅读", "写信", "键盘快捷键", "笔记", "AI 助手", "发件身份与签名", "自动回复", "过滤规则", "邮件模板", "文件夹", "标签", "筛选文件夹", "内容与发件人", "日历", "通讯录", "关于与更新"];
  for (const s of sections) {
    await section(s);
    await sleep(700);
    const text = await page.evaluate(() => document.body.innerText.split("关于与更新").slice(1).join(""));
    const bad = text.match(/[^\n]*(失败|出错|\(\d{4}\)|（\d{4}）|undefined|NaN)[^\n]*/);
    check(!bad, `${s}: ${bad?.[0]}`);
    await page.screenshot({ path: path.join(OUT, `settings-${sections.indexOf(s)}.png`) });
  }
  // 自动回复: 开启并保存, 服务器上生效。
  await section("自动回复");
  await page.locator("button[role=switch]:visible").first().click();
  await page.locator("textarea:visible").fill("Out of office (smoke).");
  await click("保存");
  await until("vacation on server", async () => (await serverList("a1", "VacationResponse"))[0]?.isEnabled === true);
  // 过滤规则: 新建一条, 服务器上有脚本。
  await section("过滤规则");
  await click("新建规则");
  await page.locator("[role=dialog] input").nth(0).fill("Shop receipts");
  await page.locator("[role=dialog] input").nth(1).fill("shop@example.test");
  await click("选择文件夹");
  await click("Receipts", { sel: "[role=option],[role=menuitem]" });
  await click("保存规则");
  await until("sieve script", async () => (await serverList("a1", "SieveScript")).length);
  // 切换语言再切回来。
  await section("外观");
  await click("简体中文", { sel: "button,[role=combobox]" });
  await click("English", { sel: "[role=option],[role=menuitem],[role=menuitemradio]", exact: false });
  await until("english ui", async () => /Appearance/.test(await bodyText()));
  await click("English", { sel: "button,[role=combobox]" });
  await click("简体中文", { sel: "[role=option],[role=menuitem],[role=menuitemradio]", exact: false });
  await until("chinese ui", async () => /外观/.test(await bodyText()));
});

step("mcp", async () => {
  await nav("AI 助手");
  const sw = page.locator("[role=switch]:visible").first();
  await sw.click();
  const file = path.join(dataDir, "mcp.json");
  const info = await until("mcp.json", () => fs.existsSync(file) && JSON.parse(fs.readFileSync(file, "utf8")));
  const headers = { authorization: `Bearer ${info.token}`, "content-type": "application/json", accept: "application/json, text/event-stream" };
  const init = await fetch(info.url, { method: "POST", headers, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-03-26", capabilities: {}, clientInfo: { name: "smoke", version: "1" } } }) });
  check(init.ok, `initialize ${init.status}`);
  const sid = init.headers.get("mcp-session-id");
  await init.text();
  const h2 = { ...headers, "mcp-session-id": sid };
  await fetch(info.url, { method: "POST", headers: h2, body: JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) }).then((r) => r.text());
  const list = await fetch(info.url, { method: "POST", headers: h2, body: JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/call", params: { name: "list_emails", arguments: { limit: 2 } } }) }).then((r) => r.text());
  check(/"emails"/.test(list), "list_emails returned no emails");
  const evil = await fetch(info.url, { method: "POST", headers: { ...headers, origin: "http://evil.test" }, body: "{}" });
  check(evil.status === 403, `request with Origin got ${evil.status}`);
  await sw.click();
  await until("mcp.json removed", () => !fs.existsSync(file));
});

step("ai", async () => {
  const ai = await startFakeAI();
  try {
    await nav("设置");
    await section("AI 助手");
    await page.locator("#ai-base").fill(ai.url + "/v1");
    await page.locator("#ai-model").fill("fake-model");
    // 开关一拨就保存 (不带 Key), 所以先开再填 Key 保存。
    await page.locator("[role=switch]:visible").first().click();
    await until("enabled", async () => (await page.evaluate(() => window.go.main.App.GetAIConfig())).enabled);
    await page.locator("#ai-key").fill("sk-smoke");
    await click("保存");
    const cfg = await until("key saved", async () => { const c = await page.evaluate(() => window.go.main.App.GetAIConfig()); return c.hasKey && c; });
    check(cfg.baseUrl === ai.url + "/v1" && cfg.model === "fake-model", `ai config ${JSON.stringify(cfg)}`);
    await nav("邮件");
    await sidebar("收件箱");
    await openEmail("a1/html1");
    await click("翻译为简体中文");
    await until("translated body", async () => (await bodyFrame().evaluate(() => document.body.innerText)).includes(TRANSLATED_PREFIX + "Hello from the newsletter"), 15000);
    await until("translated subject", async () => (await bodyText()).includes(TRANSLATED_PREFIX + "Weekly newsletter (HTML)"));
    await click("AI 总结");
    await until("summary", async () => (await bodyText()).includes(SUMMARY), 15000);
    check(ai.requests.every((r) => r.auth === "Bearer sk-smoke" && r.model === "fake-model"), "AI requests without the key / model");
    const cached = await page.evaluate(() => window.go.main.App.GetTranslation("a1", "html1", "简体中文"));
    check(JSON.parse(cached).subject === TRANSLATED_PREFIX + "Weekly newsletter (HTML)", "translation not cached");
  } finally {
    ai.close();
  }
});

step("add-sign-in", async () => {
  await nav("设置");
  await section("账户");
  await until("add sign-in dialog", async () => {
    if (await page.locator("[role=dialog] #server").count()) return true;
    await click("添加登录");
    await sleep(500);
    return false;
  });
  const d = page.locator("[role=dialog]");
  await d.locator("#server").fill(srv.url);
  await d.locator("#email").fill(srv.user2);
  await d.locator("#password").fill(srv.password2);
  await d.locator("button[type=submit]").click();
  const list = await until("second sign-in connected", async () => { const l = await page.evaluate(() => window.go.main.App.ListSignIns()); return l.length === 2 && l[1].connected && l; }, 20000);
  const key = `${list[1].accounts[0]}/b-welcome`;
  await nav("邮件");
  await sidebar("收件箱");
  await until("second login mail in unified inbox", async () => (await rowKeys()).includes(key), 15000);
  await openEmail(key);
  await toolbar("回复");
  await page.locator("[contenteditable=true]:visible").first().click();
  await page.keyboard.type("Reply from the second login.");
  await page.getByRole("button", { name: "发送" }).last().click();
  await until("sent from the second login", async () => (await serverListAs(srv.user2, srv.password2, "b1", "Email")).find((e) => e.mailboxIds.sent && e.subject === "Re: Welcome to the second login"), 15000);
});

step("shapes", async () => {
  // 界面读数据的方法返回的 JSON 与 models.ts 的字段逐个比对: 缺字段、多字段、类型不对算失败;
  // 数组 / 对象为 null 与 Go 的 nil 切片一致, 只记下来。
  const { problems, notes } = await checkShapes(page, desktop);
  fs.writeFileSync(path.join(OUT, "shapes.txt"), [...problems, "", "null where the model has an array / map (same as Go nil):", ...notes].join("\n"));
  check(!problems.length, problems.slice(0, 5).join("; "));
});

step("window-buttons", async () => {
  await nav("邮件");
  await click("最大化", WINDOW_BUTTON);
  await until("maximised", () => page.evaluate(() => window.runtime.WindowIsMaximised()));
  await click("向下还原", WINDOW_BUTTON);
  await until("restored", async () => !(await page.evaluate(() => window.runtime.WindowIsMaximised())));
  await click("最小化", WINDOW_BUTTON);
  await sleep(800);
  const min = windowState(app.pid);
  if (min !== null) check(/iconic=True/.test(min), `after minimise: ${min}`);
  // 再启动一次: 单实例把参数转给已有实例并唤出窗口。
  execFileSync(EXE, [], { env: appEnv(), stdio: "ignore", timeout: 20000 });
  await sleep(1000);
  const shown = windowState(app.pid);
  if (shown !== null) check(/visible=True iconic=False/.test(shown), `second launch did not restore: ${shown}`);
  await click("关闭", WINDOW_BUTTON);
  await sleep(800);
  const hidden = windowState(app.pid);
  if (hidden !== null) check(/visible=False/.test(hidden), `close did not hide: ${hidden}`);
  check(app.exitCode === null, "close quit the app instead of hiding it");
  execFileSync(EXE, [], { env: appEnv(), stdio: "ignore", timeout: 20000 });
  await sleep(1000);
  const back = windowState(app.pid);
  if (back !== null) check(/visible=True/.test(back), `relaunch did not show: ${back}`);
});

step("sign-out", async () => {
  await nav("设置");
  await section("账户");
  // 先移除附加登录 (连同密钥库里的密码), 再退出主登录回到登录页。
  if ((await page.evaluate(() => window.go.main.App.ListSignIns())).length > 1) {
    await click("移除");
    await click("移除", { sel: "[role=alertdialog] button,[role=dialog] button" });
    await until("extra sign-in removed", async () => (await page.evaluate(() => window.go.main.App.ListSignIns())).length === 1);
  }
  await click("退出登录");
  await click("退出登录", { sel: "[role=alertdialog] button,[role=dialog] button" });
  await until("login page again", () => page.locator("#server").count(), 15000);
  const st = await page.evaluate(() => window.go.main.App.GetSessionStatus());
  check(!st.configured && !st.connected, `status after sign-out ${JSON.stringify(st)}`);
});

// ---------- 运行 ----------
const results = [];
async function main() {
  if (fs.existsSync(dataDir) && !KEEP) {
    console.error(`removing previous ${dataDir}`);
    fs.rmSync(dataDir, { recursive: true, force: true });
    fs.rmSync(webviewDir, { recursive: true, force: true });
  }
  writePhoto(path.join(OUT, "photo.png"));
  srv = await startServer();
  console.error(`fake server ${srv.url}`);
  app = startApp();
  const conn = await connect();
  page = conn.page;
  watch(page);
  for (const s of steps) {
    if (ONLY && !ONLY.has(s.name) && s.name !== "login-page" && s.name !== "password-login") continue;
    const before = consoleErrors.length;
    const t0 = Date.now();
    try {
      await s.fn();
      results.push({ step: s.name, ok: true, ms: Date.now() - t0, console: consoleErrors.slice(before) });
    } catch (e) {
      await page.screenshot({ path: path.join(OUT, `fail-${s.name}.png`) }).catch(() => {});
      results.push({ step: s.name, ok: false, ms: Date.now() - t0, error: e.message.split("\n")[0], console: consoleErrors.slice(before) });
      // 关掉可能残留的弹窗, 让后面的步骤从干净的状态开始。
      await page.keyboard.press("Escape").catch(() => {});
    }
    const r = results.at(-1);
    console.log(`${r.ok ? "PASS" : "FAIL"} ${r.step} (${r.ms} ms)${r.error ? " — " + r.error : ""}${r.console.length ? `\n  console: ${r.console.slice(0, 3).join(" | ").slice(0, 400)}` : ""}`);
  }
  await conn.browser.close().catch(() => {});
}

try {
  await main();
} catch (e) {
  console.error("smoke aborted:", e.message);
  results.push({ step: "setup", ok: false, error: e.message });
} finally {
  fs.writeFileSync(path.join(OUT, "results.json"), JSON.stringify(results, null, 2));
  for (const p of spawned.reverse()) kill(p);
  if (!KEEP) {
    // 删掉开发实例的数据 (目录、WebView 数据、钥匙串条目、通知登记)。
    try {
      execFileSync(EXE, ["purge"], { env: appEnv(), stdio: "ignore", timeout: 60000 });
    } catch {}
    // purge 对开发实例不碰钥匙串: 删掉这个实例留下的条目 (AI Key、中途失败没退出登录时的密码)。
    if (process.platform === "win32") {
      try {
        execFileSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(here, "cleanup-keychain.ps1"), "-instance", INSTANCE], { stdio: "ignore" });
      } catch {}
    }
    // purge 不删 WebView 的数据目录 (%APPDATA%\czlmail-<实例>.exe, Go 版也一样), 这里补上;
    // WebView2 的进程退出稍慢, 重试几次。
    for (let i = 0; i < 10 && fs.existsSync(webviewDir); i++) {
      try {
        fs.rmSync(webviewDir, { recursive: true, force: true });
      } catch {
        await sleep(500);
      }
    }
  }
  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length}/${results.length} passed`);
  process.exit(failed.length ? 1 : 0);
}
