// 在页面脚本之前运行: 装上 Wails 绑定读取的 window.go / window.runtime, 转给 Tauri 命令。
// 约定与 Wails 一致: 方法参数按位置传, 失败时 Promise 以错误文本 reject;
// 事件参数是数组, 按位置展开交给回调。
(function () {
  var tauri = window.__TAURI_INTERNALS__;
  if (!tauri || window.go) return;

  window.go = { main: { App: new Proxy({}, {
    get: function (_, name) {
      if (typeof name !== "string") return undefined;
      return function () {
        return tauri.invoke("czl_call", { method: name, args: Array.prototype.slice.call(arguments) });
      };
    }
  }) } };

  var listeners = {};
  function off(name, entry) {
    var list = listeners[name];
    if (list) listeners[name] = list.filter(function (x) { return x !== entry; });
  }
  tauri.invoke("plugin:event|listen", {
    event: "czl:event",
    target: { kind: "Any" },
    handler: tauri.transformCallback(function (event) {
      var payload = event && event.payload;
      var list = payload && listeners[payload.name];
      if (!list) return;
      list.slice().forEach(function (entry) {
        if (entry.left === 0) return;
        if (entry.left > 0) entry.left--;
        try { entry.cb.apply(null, payload.args || []); } catch (e) { console.error(e); }
      });
      listeners[payload.name] = (listeners[payload.name] || []).filter(function (x) { return x.left !== 0; });
    })
  });

  function win(action) { return tauri.invoke("czl_window", { action: action }); }
  var platform = /Mac/.test(navigator.platform) ? "darwin" : /Win/.test(navigator.platform) ? "windows" : "linux";

  window.runtime = {
    EventsOnMultiple: function (name, cb, max) {
      var entry = { cb: cb, left: max };
      (listeners[name] = listeners[name] || []).push(entry);
      return function () { off(name, entry); };
    },
    EventsOff: function () {
      for (var i = 0; i < arguments.length; i++) delete listeners[arguments[i]];
    },
    EventsOffAll: function () { listeners = {}; },
    BrowserOpenURL: function (url) { tauri.invoke("czl_open_url", { url: url }); },
    WindowMinimise: function () { win("minimise"); },
    WindowToggleMaximise: function () { win("toggleMaximise"); },
    WindowIsMaximised: function () { return win("isMaximised"); },
    // 系统拖入文件随文件拖放模块迁移。
    OnFileDrop: function () {},
    OnFileDropOff: function () {},
    Environment: function () {
      return Promise.resolve({ buildType: "production", platform: platform, arch: "" });
    }
  };
})();
