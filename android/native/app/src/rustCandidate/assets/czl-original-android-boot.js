/* Baked only with the separately verified original Android Next export.
 * The old frontend source still sees the original Wails-shaped globals.
 */
(function () {
  "use strict";
  if (window.top !== window || location.origin !== "https://localhost") return;
  var wire = window.czlOriginalNative;
  if (!wire || typeof wire.postMessage !== "function" || window.go || window.runtime) return;
  var lease = "__CZL_ANDROID_ORIGINAL_NONCE__";
  function applyPlatform() {
    if (!document.documentElement) return false;
    document.documentElement.classList.add("native", "platform-android");
    return true;
  }
  if (!applyPlatform()) {
    var rootWatch = new MutationObserver(function () {
      if (applyPlatform()) rootWatch.disconnect();
    });
    rootWatch.observe(document, {childList: true});
  }
  var live = true;
  var next = 0;
  var awaiting = new Map();
  var events = new Map();
  function call(method, args) {
    if (!live || next >= 9007199254740991 || awaiting.size >= 32) return Promise.reject("native document unavailable");
    return new Promise(function (resolve, reject) {
      var id = String(++next);
      var timer = setTimeout(function () {
        awaiting.delete(id);
        reject("native request did not return; do not repeat a write");
      }, 600000);
      var packet = JSON.stringify({ id: id, nonce: lease, method: method, args: JSON.stringify(args) });
      awaiting.set(id, { timer: timer, resolve: resolve, reject: reject, packet: packet, waits: 0 });
      try { wire.postMessage(packet); }
      catch (_) { clearTimeout(timer); awaiting.delete(id); reject("native request unavailable"); }
    });
  }
  wire.onmessage = function (reply) {
    if (!live) return;
    var obj;
    try { obj = JSON.parse(reply.data); } catch (_) { return; }
    if (typeof obj.id === "string") {
      var pending = awaiting.get(obj.id);
      if (!pending) return;
      if (obj.loading === true && pending.waits++ < 100) {
        setTimeout(function () {
          if (live && awaiting.has(obj.id)) wire.postMessage(pending.packet);
        }, 100);
        return;
      }
      awaiting.delete(obj.id);
      clearTimeout(pending.timer);
      if (obj.loading === true) { pending.reject("native app did not finish loading"); return; }
      if (obj.error != null) pending.reject(String(obj.error));
      else {
        try { pending.resolve(JSON.parse(obj.result)); }
        catch (_) { pending.reject("invalid native response"); }
      }
      return;
    }
    var listeners = events.get(obj.event);
    if (!listeners || typeof obj.args !== "string") return;
    var args;
    try { args = JSON.parse(obj.args); } catch (_) { return; }
    if (!Array.isArray(args)) return;
    Array.from(listeners).forEach(function (item) {
      if (item.left === 0) return;
      if (item.left > 0 && --item.left === 0) listeners.delete(item);
      try { item.fn.apply(null, args); } catch (_) {}
    });
  };
  function event(name, fn, left) {
    if (typeof name !== "string" || typeof fn !== "function") return function () {};
    var item = { fn: fn, left: left };
    if (!events.has(name)) events.set(name, new Set());
    events.get(name).add(item);
    return function () { if (events.has(name)) events.get(name).delete(item); };
  }
  var app = new Proxy(Object.create(null), {
    get: function (_, name) {
      if (typeof name !== "string" || name === "then" || name.startsWith("__")) return undefined;
      return function () { return call(name, Array.prototype.slice.call(arguments)); };
    }
  });
  var runtime = {
    EventsOnMultiple: event,
    EventsOn: function (name, fn) { return event(name, fn, -1); },
    EventsOnce: function (name, fn) { return event(name, fn, 1); },
    EventsOff: function () { Array.prototype.forEach.call(arguments, function (name) { events.delete(name); }); },
    EventsOffAll: function () { events.clear(); },
    OnFileDrop: function () {},
    OnFileDropOff: function () {},
    // A separate, OS-confirmed link-opening port must handle this. Do not
    // give original scripts a proxy for opening arbitrary native targets.
    BrowserOpenURL: function (url) { return call("BrowserOpenURL", [url]); },
    Environment: function () { return call("Environment", []); }
  };
  Object.defineProperty(window, "go", { value: Object.freeze({ main: Object.freeze({ App: app }) }) });
  Object.defineProperty(window, "runtime", { value: Object.freeze(runtime) });
  addEventListener("pagehide", function () {
    live = false; lease = ""; events.clear();
    awaiting.forEach(function (item) {
      clearTimeout(item.timer);
      item.reject("native document was retired; do not repeat a write");
    });
    awaiting.clear();
    wire.onmessage = null;
  }, { once: true });
})();

