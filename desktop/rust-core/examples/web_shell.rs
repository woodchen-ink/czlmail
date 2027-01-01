//! 在浏览器里跑真实界面与真实内核 (开发用, 不进正式程序): 手机尺寸的界面在 Linux / WSL 上也能看, 不必打包装到手机。
//!
//! ```text
//! cargo run -p czlmail-core --features test-support --example fake_server     # 第一行输出里有地址与账号
//! CZLMAIL_INSTANCE=web cargo run -p czlmail-core --example web_shell          # 前端先 pnpm build
//! ```
//!
//! 打开 `http://127.0.0.1:9440/?shell=ios` (或 `android`, 不带就是桌面界面)。只听本机地址;
//! 必须设 `CZLMAIL_INSTANCE`, 不碰正式版的数据与密钥库条目。参数: `web_shell [端口] [前端产物目录]`。
//!
//! 页面里装一份与原生壳相同的 `window.go` / `window.runtime`, 方法调用 POST 到 `/__call`, 事件长轮询 `/__events`,
//! `/czl-*` 交给内核。文件选择、通知这类宿主能力没有, 调到时由内核照常报错。

use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    extract::{Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use czlmail_core::{
    App, AppOptions, EventSink,
    local_http::{self, LocalHttp, LocalRequest},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

/// 界面资源之前注入: 平台标记与绑定。平台标记同 `frontend/lib/native-bridge.ts`。
const BOOT: &str = r#"<script>(function () {
  var q = new URLSearchParams(location.search).get("shell");
  if (q) sessionStorage.setItem("shell", q);
  var shell = q || sessionStorage.getItem("shell");
  if (shell === "ios" || shell === "android") document.documentElement.classList.add("native", "platform-" + shell);
  // iOS 壳的本地路径走 czl-local://, 浏览器里换回同源的相对路径。
  var fetchPage = window.fetch;
  window.fetch = function (url, init) { return fetchPage(typeof url === "string" ? url.replace("czl-local://app/", "/") : url, init); };
  function call(method, args) {
    return fetch("/__call", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ method: method, args: args }) })
      .then(function (r) { return r.json(); })
      .then(function (r) { if (r.error) throw r.error; return r.result; });
  }
  window.go = { main: { App: new Proxy({}, { get: function (_, name) {
    if (typeof name !== "string") return undefined;
    return function () { return call(name, Array.prototype.slice.call(arguments)); };
  } }) } };
  var listeners = {};
  function off(name, l) { listeners[name] = (listeners[name] || []).filter(function (x) { return x !== l; }); }
  window.runtime = {
    EventsOnMultiple: function (name, cb, max) {
      var l = { cb: cb, left: max };
      (listeners[name] = listeners[name] || []).push(l);
      return function () { off(name, l); };
    },
    EventsOff: function () { for (var i = 0; i < arguments.length; i++) delete listeners[arguments[i]]; },
    EventsOffAll: function () { listeners = {}; },
    BrowserOpenURL: function (url) { console.info("open", url); },
    OnFileDrop: function () {}, OnFileDropOff: function () {},
    Environment: function () { return Promise.resolve({ buildType: "dev", platform: shell || "linux", arch: "amd64" }); }
  };
  function poll(since) {
    fetch("/__events?since=" + since).then(function (r) { return r.json(); }).then(function (r) {
      r.events.forEach(function (e) {
        (listeners[e.name] || []).slice().forEach(function (l) {
          if (l.left > 0 && --l.left === 0) off(e.name, l);
          l.cb.apply(null, e.args);
        });
      });
      poll(r.next);
    }, function () { setTimeout(function () { poll(since); }, 1000); });
  }
  fetch("/__events?since=-1").then(function (r) { return r.json(); }).then(function (r) { poll(r.next); });
})();</script>"#;

#[derive(Default)]
struct Events {
    log: Mutex<Vec<Value>>,
    changed: Notify,
}

struct Sink(Arc<Events>);

impl EventSink for Sink {
    fn emit(&self, name: &str, args: Vec<Value>) {
        if let Ok(mut log) = self.0.log.lock() {
            log.push(json!({"name": name, "args": args}));
        }
        self.0.changed.notify_waiters();
    }
}

#[derive(Clone)]
struct Web {
    app: Arc<App>,
    events: Arc<Events>,
    root: Arc<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("CZLMAIL_INSTANCE")
        .unwrap_or_default()
        .is_empty()
    {
        return Err("set CZLMAIL_INSTANCE so the real profile is not touched".into());
    }
    let mut argv = std::env::args().skip(1);
    let port: u16 = argv.next().map_or(Ok(9440), |p| p.parse())?;
    let root = argv.next().map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../frontend/out"),
        PathBuf::from,
    );

    let events = Arc::new(Events::default());
    let app = App::new(AppOptions::new(
        czlmail_core::paths::data_dir()?,
        "dev".to_owned(),
        Arc::new(Sink(events.clone())),
    ));
    let restore = app.startup();
    app.restore_sign_ins(restore);

    let router = Router::new()
        .route("/__call", post(call))
        .route("/__events", get(poll))
        .fallback(files)
        .with_state(Web {
            app,
            events,
            root: Arc::new(root),
        });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("http://127.0.0.1:{port}/?shell=ios");
    axum::serve(listener, router).await?;
    Ok(())
}

#[derive(Deserialize)]
struct Call {
    method: String,
    args: Vec<Value>,
}

async fn call(State(web): State<Web>, Json(req): Json<Call>) -> Json<Value> {
    Json(match web.app.call(&req.method, req.args).await {
        Ok(result) => json!({"result": result}),
        Err(err) => json!({"error": err.to_string()}),
    })
}

#[derive(Deserialize)]
struct Since {
    since: i64,
}

/// 从第 `since` 个事件起的全部事件; 还没有就等, 最多 20 秒。负数只问现在到第几个了。
async fn poll(State(web): State<Web>, Query(q): Query<Since>) -> Json<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let changed = web.events.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let (events, next) = {
            let log = web
                .events
                .log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let from = usize::try_from(q.since).unwrap_or(log.len());
            (log.get(from..).unwrap_or_default().to_vec(), log.len())
        };
        if !events.is_empty()
            || q.since < 0
            || tokio::time::timeout_at(deadline, changed).await.is_err()
        {
            return Json(json!({"events": events, "next": next}));
        }
    }
}

async fn files(State(web): State<Web>, req: Request) -> Response {
    let path = req.uri().path().to_owned();
    if local_http::is_local_path(&path) {
        let local = LocalRequest {
            method: req.method().as_str().to_owned(),
            path_and_query: req
                .uri()
                .path_and_query()
                .map_or(path, |pq| pq.as_str().to_owned()),
            headers: req
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
                .collect(),
        };
        let res = web.app.serve(local).await;
        let mut out = Response::builder().status(res.status);
        for (k, v) in &res.headers {
            out = out.header(k.as_str(), v.as_str());
        }
        return out
            .body(Body::from(res.body))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    let rel = Path::new(path.trim_start_matches('/'));
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = if rel.as_os_str().is_empty() {
        web.root.join("index.html")
    } else {
        web.root.join(rel)
    };
    let Ok(bytes) = std::fs::read(&file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = mime_guess::from_path(&file).first_or_octet_stream();
    if mime.essence_str() == "text/html" {
        let html = String::from_utf8_lossy(&bytes).replacen("<head>", &format!("<head>{BOOT}"), 1);
        return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    }
    ([(header::CONTENT_TYPE, mime.as_ref().to_owned())], bytes).into_response()
}
