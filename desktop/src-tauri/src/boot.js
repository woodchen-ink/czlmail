// 在页面脚本之前运行: 装上 Wails 绑定读取的 window.go / window.runtime, 转给 Tauri 命令。
// 约定与 Wails 一致: 方法参数按位置传, 失败时 Promise 以错误文本 reject;
// 事件参数是数组, 按位置展开交给回调。
//
// 界面用到的 Wails 运行时 (frontend/wailsjs/runtime/runtime.js 转到 window.runtime):
//   EventsOn / EventsOnMultiple / EventsOff / EventsOffAll  后端事件 (单一 Tauri 事件 czl:event 分发)
//   BrowserOpenURL                                          系统浏览器 (只放行 http / https / mailto)
//   WindowMinimise / WindowToggleMaximise / WindowIsMaximised  界面自绘的窗口按钮
//   WindowShow                                             把本窗口唤到前台 (独立窗口, 见 lib/popout.ts)
//   OnFileDrop / OnFileDropOff                              系统拖入的文件 (见下面「拖放」)
//   Environment                                             平台
// 另外两处没有经过运行时的 Wails 约定也在这里接上:
//   - 拖动窗口: CSS 变量 --wails-draggable: drag 的区域按住拖动 (globals.css 的 .titlebar);
//     双击最大化由界面自己处理 (components/window-controls.tsx)
//   - 拖放: Wails 原生层交出文件路径, 这里读出文件内容交给壳写成本地副本 (src-tauri/src/drop.rs)
(function () {
  var tauri = window.__TAURI_INTERNALS__;
  // 只装在主页面: WebView2 的初始化脚本对子框架同样生效, 邮件正文的沙箱 iframe 里也会跑到这里。
  // 正文里不该有绑定 (Wails 的运行时也只在主页面), 装上的事件订阅还会以 null 源向壳发请求、被拒后报错。
  // 子框架里只拦下拖进来的文件, 免得 WebView 把框架导航到这个文件。
  if (tauri && window.top !== window.self) {
    var stopFiles = function (e) {
      if (e.dataTransfer && Array.prototype.indexOf.call(e.dataTransfer.types || [], "Files") >= 0) e.preventDefault();
    };
    window.addEventListener("dragover", stopFiles);
    window.addEventListener("drop", stopFiles);
    return;
  }
  if (!tauri || window.go) return;

  window.go = { main: { App: new Proxy({}, {
    get: function (_, name) {
      if (typeof name !== "string") return undefined;
      return function () {
        return tauri.invoke("czl_call", { method: name, args: Array.prototype.slice.call(arguments) });
      };
    }
  }) } };

  // ---- 事件 ----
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

  // ---- 窗口 ----
  function win(action) { return tauri.invoke("czl_window", { action: action }); }
  var platform = /Mac/.test(navigator.platform) ? "darwin" : /Win/.test(navigator.platform) ? "windows" : "linux";

  // 同 Wails: 在 drag 区域按下左键后真的移动了才开始拖, 单击、双击照常交给页面
  // (一按下就拖, 双击会被系统当成双击标题栏, 与界面自己的双击最大化撞在一起)。
  var dragArmed = false;
  window.addEventListener("mousedown", function (e) {
    dragArmed = false;
    if (e.button !== 0 || e.detail > 1 || !(e.target instanceof Element)) return;
    dragArmed = getComputedStyle(e.target).getPropertyValue("--wails-draggable").trim() === "drag";
  });
  window.addEventListener("mousemove", function (e) {
    if (!dragArmed) return;
    dragArmed = false;
    if (e.buttons === 1) win("startDrag");
  });
  window.addEventListener("mouseup", function () { dragArmed = false; });

  // ---- 拖放 ----
  var dropHandlers = [];
  function hasFiles(e) {
    return !!(e.dataTransfer && Array.prototype.indexOf.call(e.dataTransfer.types || [], "Files") >= 0);
  }
  // 界面里的元素接住拖动 (邮件拖到文件夹等) 时已经 preventDefault, 这里不动;
  // 没人接的一律拦下: 不拦的话拖进来的链接、文件会把主页面导航走。
  window.addEventListener("dragover", function (e) {
    if (e.defaultPrevented && !hasFiles(e)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = hasFiles(e) && dropHandlers.length ? "copy" : "none";
  });
  window.addEventListener("drop", function (e) {
    var files = hasFiles(e);
    if (e.defaultPrevented && !files) return;
    e.preventDefault();
    if (!files || !dropHandlers.length) return;
    // 条目要在事件处理期间取出, 之后 dataTransfer 就空了。
    var items = Array.prototype.slice.call(e.dataTransfer.items || []);
    var roots = [];
    items.forEach(function (item) {
      if (item.kind !== "file") return;
      var entry = item.webkitGetAsEntry && item.webkitGetAsEntry();
      if (entry) roots.push(entry);
      else { var file = item.getAsFile(); if (file) roots.push({ isFile: true, name: file.name, file: function (ok) { ok(file); } }); }
    });
    var x = e.clientX, y = e.clientY;
    saveDropped(roots).then(function (paths) {
      if (!paths.length) return;
      dropHandlers.slice().forEach(function (cb) {
        try { cb(x, y, paths); } catch (err) { console.error(err); }
      });
    });
  });

  // 同 Go 版上传整个文件夹的上限: 误拖一个巨大的目录时不至于把内存读满。
  var MAX_DROP_ENTRIES = 5000;
  function saveDropped(roots) {
    var batch = "";
    var bytes = new Uint8Array(12);
    crypto.getRandomValues(bytes);
    for (var i = 0; i < bytes.length; i++) batch += (bytes[i] % 36).toString(36);
    var count = 0;
    function send(rel, kind, body) {
      if (++count > MAX_DROP_ENTRIES) return Promise.reject(new Error("too many dropped entries"));
      return tauri.invoke("czl_drop_file", body, {
        headers: { "x-czl-drop": batch, "x-czl-path": encodeURIComponent(rel), "x-czl-kind": kind }
      });
    }
    function readAll(reader) {
      return new Promise(function (ok, fail) {
        var all = [];
        (function next() {
          reader.readEntries(function (chunk) {
            if (!chunk.length) return ok(all);
            all = all.concat(Array.prototype.slice.call(chunk));
            next();
          }, fail);
        })();
      });
    }
    function save(entry, parent) {
      var rel = parent ? parent + "/" + entry.name : entry.name;
      if (entry.isDirectory) {
        return send(rel, "dir", new Uint8Array(0)).then(function (path) {
          return readAll(entry.createReader()).then(function (children) {
            // 一个一个写: 并发读大文件夹会把所有文件同时读进内存。
            return children.reduce(function (done, child) {
              return done.then(function () { return save(child, rel); });
            }, Promise.resolve());
          }).then(function () { return path; });
        });
      }
      return new Promise(function (ok, fail) { entry.file(ok, fail); })
        .then(function (file) { return file.arrayBuffer(); })
        .then(function (buffer) { return send(rel, "file", new Uint8Array(buffer)); });
    }
    var paths = [];
    return roots.reduce(function (done, entry) {
      return done.then(function () {
        return save(entry, "").then(function (path) { paths.push(path); }, function (err) { console.error("drop", err); });
      });
    }, Promise.resolve()).then(function () { return paths; });
  }

  window.runtime = {
    EventsOnMultiple: function (name, cb, max) {
      var entry = { cb: cb, left: max };
      (listeners[name] = listeners[name] || []).push(entry);
      return function () { off(name, entry); };
    },
    EventsOn: function (name, cb) { return window.runtime.EventsOnMultiple(name, cb, -1); },
    EventsOnce: function (name, cb) { return window.runtime.EventsOnMultiple(name, cb, 1); },
    EventsOff: function () {
      for (var i = 0; i < arguments.length; i++) delete listeners[arguments[i]];
    },
    EventsOffAll: function () { listeners = {}; },
    BrowserOpenURL: function (url) { tauri.invoke("czl_open_url", { url: url }); },
    WindowMinimise: function () { win("minimise"); },
    WindowToggleMaximise: function () { win("toggleMaximise"); },
    WindowIsMaximised: function () { return win("isMaximised"); },
    WindowShow: function () { win("show"); },
    // useDropTarget (只在 --wails-drop-target 区域触发) 界面没用, 一律整窗口接收。
    OnFileDrop: function (cb) { dropHandlers.push(cb); },
    OnFileDropOff: function () { dropHandlers = []; },
    Environment: function () {
      return Promise.resolve({ buildType: "production", platform: platform, arch: "" });
    }
  };
})();
