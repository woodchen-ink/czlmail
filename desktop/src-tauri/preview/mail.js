"use strict";

const byId = (id) => document.getElementById(id);
const call = (method, ...args) =>
  window.__TAURI__.core.invoke("mail_preview", { request: { method, args } });

// Native watchdog is opt-in. Reports are no-ops without it, and no URL is
// retained. This still runs only in the separate offline sample document.
if (typeof location !== "undefined") {
  const nav = performance.getEntriesByType("navigation")[0]?.type ?? "unknown";
  call("ReportPageLoad", nav, location.href).catch(() => {});
  window.addEventListener("pagehide", () => {
    call("ReportPageLeave", location.href).catch(() => {});
  }, { once: true });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) call("OfflinePageHidden").catch(() => {});
  });
}

// Two visible rows plus one lookahead so the five-row sample exercises paging.
const pageSize = 2;
const readCall = (method, ...args) =>
  window.go?.main?.App?.[method]?.(...args) ?? call(method, ...args);
let revision = 0;
let detailRevision = 0;

function closeReader() {
  ++detailRevision;
  byId("reader").hidden = true;
  byId("thread-toggle").hidden = true;
  byId("thread-toggle").onclick = null;
  byId("thread-status").textContent = "";
  byId("thread-members").replaceChildren();
  byId("messages").hidden = false;
  byId("paging").hidden = byId("previous").disabled && byId("next").disabled;
  for (const id of ["subject", "sender", "body", "attachments"]) byId(id).textContent = "";
}

async function read(row) {
  closeReader();
  const token = detailRevision;
  byId("messages").hidden = true;
  byId("paging").hidden = true;
  byId("reader").hidden = false;
  byId("body").textContent = "正在读取本地示例…";
  try {
    const detail = await readCall("GetEmail", row.accountId, row.id);
    if (token !== detailRevision) return;
    if (detail?.accountId !== row.accountId || detail?.id !== row.id) throw new Error();
    byId("subject").textContent = detail.subject || "(无主题)";
    byId("sender").textContent = (detail.from ?? []).map((address) => address.name || address.email).join("、");
    // No HTML parsing, link activation, inline image decoding or remote fetch.
    byId("body").textContent = detail.bodyFetched
      ? (detail.bodyText || detail.preview || "此示例没有可显示的纯文本")
      : "此示例正文未缓存，仅显示摘要。\n" + (detail.preview || "");
    byId("attachments").textContent = (detail.attachments ?? [])
      .filter((file) => !file.inline && !file.cid)
      .map((file) => file.name).join(" · ");
    if (detail.threadId) {
      const toggle = byId("thread-toggle");
      toggle.hidden = false;
      toggle.disabled = false;
      toggle.onclick = () => showThread(detail, token, toggle);
    }
  } catch {
    if (token === detailRevision) byId("body").textContent = "无法读取此示例邮件 (1007)";
  }
}

function select(button, title, method, ...args) {
  document.querySelectorAll("nav button").forEach((item) => {
    item.setAttribute("aria-pressed", String(item === button));
  });
  byId("heading").textContent = title;
  return page(method, args, 0);
}

async function showThread(detail, token, toggle) {
  if (token !== detailRevision || toggle.disabled) return;
  toggle.disabled = true;
  byId("thread-status").textContent = "正在读取本地会话…";
  try {
    const members = (await readCall("ThreadEmails", detail.accountId, detail.id)) ?? [];
    if (token !== detailRevision) return;
    const items = document.createDocumentFragment();
    let count = 0;
    for (const member of members) {
      if (member.accountId !== detail.accountId || member.threadId !== detail.threadId) continue;
      const row = document.createElement("li");
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = member.subject || "(无主题)";
      button.setAttribute("aria-current", String(member.id === detail.id));
      button.onclick = () => read(member);
      row.append(button);
      items.append(row);
      count++;
    }
    byId("thread-members").replaceChildren(items);
    byId("thread-status").textContent = count ? "" : "没有本地会话邮件";
  } catch {
    if (token === detailRevision) byId("thread-status").textContent = "无法读取本地会话 (1003)";
  } finally {
    if (token === detailRevision) toggle.disabled = false;
  }
}

async function page(method, args, offset) {
  const current = ++revision;
  closeReader();
  byId("paging").hidden = true;
  byId("messages").replaceChildren();
  byId("status").textContent = "正在加载示例…";
  try {
    const fetched = (await call(method, ...args, pageSize + 1, offset)) ?? [];
    if (current !== revision) return;
    const rows = fetched.slice(0, pageSize);
    const list = document.createDocumentFragment();
    for (const row of rows) {
      const item = document.createElement("li");
      const subject = document.createElement("button");
      subject.type = "button";
      subject.onclick = () => read(row);
      const preview = document.createElement("p");
      const meta = document.createElement("small");
      subject.textContent = row.subject || "(无主题)";
      preview.textContent = row.preview;
      meta.textContent = [
        row.accountId === "c" ? "个人" : "共享",
        new Date(row.receivedAt).toLocaleString("zh-CN"),
        row.isUnread && "未读",
        row.isPinned && "置顶",
        row.isFlagged && "星标",
        row.threadCount > 1 && (row.threadCount + " 封会话"),
        ...(row.attachmentNames ?? []),
      ].filter(Boolean).join(" · ");
      item.append(subject, preview, meta);
      list.append(item);
    }
    byId("messages").replaceChildren(list);
    byId("previous").disabled = offset === 0;
    byId("next").disabled = fetched.length <= pageSize;
    byId("paging").hidden = offset === 0 && fetched.length <= pageSize;
    byId("previous").onclick = () => page(method, args, Math.max(offset - pageSize, 0));
    byId("next").onclick = () => page(method, args, offset + pageSize);
    byId("status").textContent = rows.length
      ? "第 " + (offset + 1) + "–" + (offset + rows.length) + " 封示例邮件" : "此文件夹为空";
  } catch {
    if (current === revision) byId("status").textContent = "无法读取离线示例 (1003)";
  }
}

byId("back").onclick = closeReader;

async function folders(account, label, root) {
  const rows = (await call("ListMailboxes", account)) ?? [];
  for (const box of rows) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = box.name;
    button.onclick = () => select(button, label + " · " + box.name, "ListEmails", account, box.id);
    byId(root).append(button);
  }
}

byId("all").onclick = () => select(byId("all"), "全部账号 · 收件箱", "ListUnified", "inbox");
byId("unread").onclick = () => select(byId("unread"), "全部账号 · 未读", "ListUnified", "unread");
Promise.all([folders("c", "个人", "personal"), folders("s2~c", "共享", "shared")])
  .catch(() => { byId("status").textContent = "无法读取示例文件夹 (1003)"; });
byId("all").onclick();
