/* First-party Wails-compatible globals for the immutable original desktop UI.
 * Inject only into the platform-verified top frame and after verifying the
 * export digest. The argument token is one document, not an app credential.
 */
(function () {
  "use strict";
  if (window.top !== window) return;
  if (!location.href.startsWith("czl-original://app/") && !location.href.startsWith("https://czl-original.localhost/")) return;
  var native = window.__TAURI_INTERNALS__;
  if (!native || typeof native.invoke !== "function" || window.go) return;
  var lease = "__CZL_ORIGINAL_LEASE__";
  var invoke = native.invoke.bind(native);
  var events = new Map();
  var waiting = false;
  var active = true;
  function call(method, args) {
    if (!active) return Promise.reject("native document is no longer active");
    if (typeof method !== "string" || method.length > 80 || !Array.isArray(args)) {
      return Promise.reject("unsupported native method");
    }
    return invoke("czl_original", { token: lease, method: method, args: JSON.stringify(args) });
  }
  var wailsApp = new Proxy(Object.create(null), {
    get: function (_, name) {
      if (typeof name !== "string" || name === "then" || name.startsWith("__")) return undefined;
      return function () { return call(name, Array.prototype.slice.call(arguments)); };
    },
    set: function () { return false; }
  });
  Object.defineProperty(window, "go", { value: Object.freeze({ main: Object.freeze({ App: wailsApp }) }) });
  function register(name, callback, max) {
    if (typeof name !== "string" || typeof callback !== "function") return function () {};
    var item = { callback: callback, left: max };
    if (!events.has(name)) events.set(name, new Set());
    events.get(name).add(item);
    return function () { if (events.has(name)) events.get(name).delete(item); };
  }
  var runtime = {
    EventsOnMultiple: function (name, callback, max) { return register(name, callback, max); },
    EventsOn: function (name, callback) { return register(name, callback, -1); },
    EventsOnce: function (name, callback) { return register(name, callback, 1); },
    EventsOff: function () { Array.prototype.forEach.call(arguments, function (n) { events.delete(n); }); },
    EventsOffAll: function () { events.clear(); }
  };
  Object.defineProperty(window, "runtime", { value: Object.freeze(runtime) });
  var interval = setInterval(function () {
    if (!active || waiting || events.size === 0) return;
    waiting = true;
    call("__original_events", []).then(function (batch) {
      if (!Array.isArray(batch) || !active) return;
      batch.forEach(function (event) {
        if (!event || !events.has(event.name) || !Array.isArray(event.args)) return;
        var subscriptions = events.get(event.name);
        Array.from(subscriptions).forEach(function (item) {
          if (item.left === 0) return;
          if (item.left > 0 && --item.left === 0) subscriptions.delete(item);
          item.callback.apply(null, event.args);
        });
      });
    }, function () {}).finally(function () { waiting = false; });
  }, 200);
  addEventListener("pagehide", function () {
    active = false;
    lease = "";
    events.clear();
    clearInterval(interval);
  }, { once: true });
})();
