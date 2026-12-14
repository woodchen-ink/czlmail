/* Original macOS/iOS Wails projection, injected only by verified WebKit. */
(function () {
  "use strict";
  if (window.top !== window || !location.href.startsWith("czl-original://app/")) return;
  var handler = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.czlOriginalApple;
  if (!handler || typeof handler.postMessage !== "function" || window.go || window.runtime) return;
  var nonce = "__CZL_ORIGINAL_LEASE__";
  var live = true;
  var listeners = new Map();
  var waiting = false;
  function call(method, args) {
    if (!live || typeof method !== "string" || method.length > 80 || !Array.isArray(args)) {
      return Promise.reject("native document unavailable");
    }
    var request = { nonce: nonce, method: method, args: JSON.stringify(args) };
    function once(retries) {
      if (!live) return Promise.reject("native document unavailable");
      return handler.postMessage(request).then(function (reply) {
        // Only a native document-start status proves no task was enqueued.
        if (reply && reply.czlLoading === true) {
          if (retries <= 0) throw "native app did not finish loading";
          return new Promise(function (ready) { setTimeout(ready, 100); }).then(function () {
            return once(retries - 1);
          });
        }
        return JSON.parse(reply);
      });
    }
    return once(100);
  }
  var app = new Proxy(Object.create(null), {
    get: function (_, name) {
      if (typeof name !== "string" || name === "then" || name.startsWith("__")) return undefined;
      return function () { return call(name, Array.prototype.slice.call(arguments)); };
    }
  });
  function register(name, fn, count) {
    if (typeof name !== "string" || typeof fn !== "function") return function () {};
    var item = { fn: fn, left: count };
    if (!listeners.has(name)) listeners.set(name, new Set());
    listeners.get(name).add(item);
    return function () { if (listeners.has(name)) listeners.get(name).delete(item); };
  }
  var runtime = {
    EventsOnMultiple: register,
    EventsOn: function (name, fn) { return register(name, fn, -1); },
    EventsOnce: function (name, fn) { return register(name, fn, 1); },
    EventsOff: function () { Array.prototype.forEach.call(arguments, function (name) { listeners.delete(name); }); },
    EventsOffAll: function () { listeners.clear(); },
    OnFileDrop: function () {},
    OnFileDropOff: function () {},
    BrowserOpenURL: function (url) { return call("BrowserOpenURL", [url]); }
  };
  Object.defineProperty(window, "go", { value: Object.freeze({ main: Object.freeze({ App: app }) }) });
  Object.defineProperty(window, "runtime", { value: Object.freeze(runtime) });
  var timer = setInterval(function () {
    if (!live || waiting || listeners.size === 0) return;
    waiting = true;
    call("__original_events", []).then(function (rows) {
      if (!live || !Array.isArray(rows)) return;
      rows.forEach(function (event) {
        if (!event || !Array.isArray(event.args) || !listeners.has(event.name)) return;
        var subscribers = listeners.get(event.name);
        Array.from(subscribers).forEach(function (item) {
          if (item.left === 0) return;
          if (item.left > 0 && --item.left === 0) subscribers.delete(item);
          try { item.fn.apply(null, event.args); } catch (_) {}
        });
      });
    }, function () {}).finally(function () { waiting = false; });
  }, 250);
  addEventListener("pagehide", function () {
    live = false; nonce = ""; listeners.clear(); clearInterval(timer);
  }, { once: true });
})();

