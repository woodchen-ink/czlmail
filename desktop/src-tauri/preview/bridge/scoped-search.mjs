// Install only in an explicitly selected synthetic host document. Never add
// this partial binding to the legacy Wails or Capacitor bootstrap.
export function offlineSearchMethods(invoke) {
  return {
    SearchEmailsScoped(scope, query, limit) {
      return Promise.resolve().then(() => invoke("mail_preview", {
        request: { method: "SearchEmailsScoped", args: [scope, query, limit] },
      }));
    },
    SearchEmailsScopedOnServer() {
      return Promise.reject("1001 server search unavailable in offline host");
    },
  };
}

export function installOfflineSearchBindings(target, invoke) {
  if (typeof invoke !== "function" || "go" in target || "Capacitor" in target) {
    return false;
  }
  const App = Object.freeze(offlineSearchMethods(invoke));
  Object.defineProperty(target, "go", {
    value: Object.freeze({ main: Object.freeze({ App }) }),
  });
  return true;
}
