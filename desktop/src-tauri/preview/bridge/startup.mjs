import { offlineSearchMethods } from "./scoped-search.mjs";

const validPayloads = new Map([
  ["session:accounts-changed", (args) => args.length === 0],
  ["mail:changed", (args) => args.length === 1 && typeof args[0] === "string"],
]);

// Injection belongs to a deliberately isolated offline host. Do not load this
// in the real Next/Wails or Capacitor bootstrap. It does not simulate auth.
export function installOfflineStartupBindings(target, invoke, subscribe) {
  if (typeof invoke !== "function" || typeof subscribe !== "function"
      || "go" in target || "runtime" in target || "Capacitor" in target
      || !Object.isExtensible(target)) {
    return false;
  }
  const call = (method, args) => Promise.resolve().then(
    () => invoke("mail_preview", { request: { method, args } }),
  );
  const App = Object.freeze({
    GetSessionStatus: () => call("GetSessionStatus", []),
    ListAccounts: () => call("ListAccounts", []),
    GetEmail: (account, id) => call("GetEmail", [account, id]),
    ThreadEmails: (account, id) => call("ThreadEmails", [account, id]),
    LatestInThread: (account, thread) => call("LatestInThread", [account, thread]),
    FetchBody: (account, id) => call("FetchBody", [account, id]),
    MarkRead: (account, ids, read) => call("MarkRead", [account, ids, read]),
    ListMailboxes: (id) => call("ListMailboxes", [id]),
    ListEmails: (account, mailbox, limit, offset) => call("ListEmails", [account, mailbox, limit, offset]),
    // No native value can enable remote content in this binding.
    IsSenderTrusted: (account, address) =>
      call("IsSenderTrusted", [account, address]).then(() => false, () => false),
    ListUnified: (view, limit, offset) => call("ListUnified", [view, limit, offset]),
    ReportPageLoad: (navigation, url) => call("ReportPageLoad", [navigation, url]),
    ReportPageLeave: (url) => call("ReportPageLeave", [url]),
    ...offlineSearchMethods(invoke),
  });
  const runtime = Object.freeze({
    EventsOnMultiple(name, callback, remaining) {
      const valid = validPayloads.get(name);
      // No connected/sign-in-required event is manufactured from cached data.
      if (!valid || typeof callback !== "function" || !Number.isInteger(remaining) || remaining === 0) {
        return () => {};
      }
      let stopped = false;
      let release = () => {};
      const off = () => {
        if (stopped) return;
        stopped = true;
        release();
      };
      const cancel = subscribe(name, (payload) => {
        if (stopped || !Array.isArray(payload) || !valid(payload)) return;
        if (remaining > 0 && --remaining === 0) off();
        callback(...payload);
      });
      if (typeof cancel === "function") {
        release = cancel;
        // A host can synchronously deliver during subscription.
        if (stopped) release();
      }
      return off;
    },
  });
  Object.defineProperties(target, {
    go: { value: Object.freeze({ main: Object.freeze({ App }) }) },
    runtime: { value: runtime },
  });
  return true;
}
