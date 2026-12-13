"use strict";

const byId = (id) => document.getElementById(id);
const call = (method, ...args) =>
  window.__TAURI__.core.invoke("mail_preview", { request: { method, args } });

let revision = 0;
async function select(button, title, method, ...args) {
  const current = ++revision;
  document.querySelectorAll("nav button").forEach((item) => {
    item.setAttribute("aria-pressed", String(item === button));
  });
  byId("heading").textContent = title;
  byId("messages").replaceChildren();
  byId("status").textContent = "正在加载示例…";
  try {
    const rows = (await call(method, ...args)) ?? [];
    if (current !== revision) return;
    const list = document.createDocumentFragment();
    for (const row of rows) {
      const item = document.createElement("li");
      const subject = document.createElement("strong");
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
    byId("status").textContent = rows.length ? rows.length + " 封示例邮件" : "此文件夹为空";
  } catch {
    if (current === revision) byId("status").textContent = "无法读取离线示例 (1003)";
  }
}

async function folders(account, label, root) {
  const rows = (await call("ListMailboxes", account)) ?? [];
  for (const box of rows) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = box.name;
    button.onclick = () => select(button, label + " · " + box.name, "ListEmails", account, box.id, 50, 0);
    byId(root).append(button);
  }
}

byId("all").onclick = () => select(byId("all"), "全部账号 · 收件箱", "ListUnified", "inbox", 50, 0);
byId("unread").onclick = () => select(byId("unread"), "全部账号 · 未读", "ListUnified", "unread", 50, 0);
Promise.all([folders("c", "个人", "personal"), folders("s2~c", "共享", "shared")])
  .catch(() => { byId("status").textContent = "无法读取示例文件夹 (1003)"; });
byId("all").onclick();
