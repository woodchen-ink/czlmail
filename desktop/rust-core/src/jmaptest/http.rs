//! HTTP 层: 本机随机端口上的 HTTP/1.1 服务 (同 Go 版 httptest), 路由、在线状态、认证,
//! 会话资源、上传下载与 EventSource 推送。

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use hyper::body::{Body as HttpBody, Frame, Incoming, SizeHint};
use hyper::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, WWW_AUTHENTICATE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::Mode;
use super::api;
use super::state::{Shared, StreamEntry};

/// 推送连接的缓冲: 满了就丢掉这次推送 (下一次 StateChange 带着最新的全部 state)。
const STREAM_BUFFER: usize = 16;

/// 在已绑定的端口上接受连接, 每条连接一个任务; `Shared::close_connections` 时全部断开。
pub(super) fn serve(listener: TcpListener, shared: Arc<Shared>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let shared = Arc::clone(&shared);
            let mut kill = shared.kill.subscribe();
            tokio::spawn(async move {
                let svc_shared = Arc::clone(&shared);
                let service = service_fn(move |req| {
                    let shared = Arc::clone(&svc_shared);
                    async move { route(shared, req).await }
                });
                let conn = http1::Builder::new().serve_connection(TokioIo::new(stream), service);
                tokio::select! {
                    _ = conn => {}
                    _ = kill.changed() => {}
                }
            });
        }
    })
}

/// 服务器 Down 时不回任何响应、直接断开连接, 客户端看到的是网络错误 (同 Go 版 Hijack 后关闭)。
#[derive(Debug, thiserror::Error)]
#[error("jmaptest server is down")]
pub(super) struct Down;

async fn route(shared: Arc<Shared>, req: Request<Incoming>) -> Result<Response<Body>, Down> {
    let path = percent_decode(req.uri().path());
    let handler = match path.as_str() {
        "/.well-known/jmap" | "/jmap/session" => Handler::Session,
        "/jmap/api" => Handler::Api,
        "/jmap/eventsource" => Handler::EventSource,
        p if p.starts_with("/jmap/upload/") => Handler::Upload,
        p if p.starts_with("/jmap/download/") => Handler::Download,
        _ => return Ok(text(StatusCode::NOT_FOUND, "404 page not found")),
    };

    // 在线状态与认证 (Go 版 guard)。
    let mode = shared.lock().mode;
    match mode {
        Mode::Unavailable => {
            return Ok(text(StatusCode::SERVICE_UNAVAILABLE, "service unavailable"));
        }
        Mode::Down => return Err(Down),
        Mode::Online => {}
    }
    let Some(user) = authenticate(&shared, &req) else {
        let mut resp = text(StatusCode::UNAUTHORIZED, "unauthorized");
        resp.headers_mut().insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static(r#"Basic realm="jmaptest""#),
        );
        return Ok(resp);
    };

    Ok(match handler {
        Handler::Session => session(&shared, user),
        Handler::Api => {
            let body = match read_body(req.into_body()).await {
                Ok(body) => body,
                Err(err) => return Ok(text(StatusCode::BAD_REQUEST, &err)),
            };
            match api::handle(&shared, user, &body).await {
                Ok(v) => json_response(StatusCode::OK, &v),
                Err(api::BadRequest(msg)) => text(StatusCode::BAD_REQUEST, &msg),
            }
        }
        Handler::EventSource => event_source(&shared, user),
        Handler::Upload => {
            let content_type = req
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            let acc_id = path.trim_start_matches("/jmap/upload/").to_owned();
            match read_body(req.into_body()).await {
                Ok(data) => upload(&shared, user, &acc_id, &content_type, data),
                Err(err) => text(StatusCode::BAD_REQUEST, &err),
            }
        }
        Handler::Download => {
            let wanted_type = req.uri().query().and_then(|q| {
                url::form_urlencoded::parse(q.as_bytes())
                    .find(|(k, _)| k == "type")
                    .map(|(_, v)| v.into_owned())
            });
            download(&shared, user, &path, wanted_type.as_deref())
        }
    })
}

enum Handler {
    Session,
    Api,
    EventSource,
    Upload,
    Download,
}

fn authenticate(shared: &Shared, req: &Request<Incoming>) -> Option<usize> {
    let header = req.headers().get(AUTHORIZATION)?.to_str().ok()?;
    let raw = header.strip_prefix("Basic ")?;
    let dec = String::from_utf8(STANDARD.decode(raw).ok()?).ok()?;
    let (name, pass) = dec.split_once(':')?;
    let st = shared.lock();
    let idx = *st.users.get(&name.to_lowercase())?;
    let u = st.user_list.get(idx)?;
    (!u.rejected && u.password == pass).then_some(idx)
}

fn session(shared: &Shared, user: usize) -> Response<Body> {
    let st = shared.lock();
    let no_upstream = st.user_list.get(user).is_some_and(|u| u.no_upstream);
    if no_upstream {
        let body = json!({
            "type": "https://czl.net/jmap/gateway/no-upstream", "status": 403, "code": 40301, "msg": "no_upstream",
            "detail": "No mailbox is connected to this gateway user yet.", "adminUrl": format!("{}/admin/", st.url),
        });
        drop(st);
        return problem(StatusCode::FORBIDDEN, &body);
    }
    let body = st.session(user);
    drop(st);
    json_response(StatusCode::OK, &body)
}

fn upload(
    shared: &Shared,
    user: usize,
    acc_id: &str,
    content_type: &str,
    data: Vec<u8>,
) -> Response<Body> {
    let mut st = shared.lock();
    if st.account_for(user, acc_id).is_none() {
        return text(StatusCode::NOT_FOUND, "account not found");
    }
    st.seq += 1;
    let id = format!("blob{}", st.seq);
    let size = data.len();
    st.blobs.insert(format!("{acc_id}/{id}"), data);
    drop(st);
    json_response(
        StatusCode::OK,
        &json!({"accountId": acc_id, "blobId": id, "type": content_type, "size": size}),
    )
}

fn download(shared: &Shared, user: usize, path: &str, wanted_type: Option<&str>) -> Response<Body> {
    let rest = path.trim_start_matches("/jmap/download/");
    let parts: Vec<&str> = rest.splitn(3, '/').collect();
    let [acc_id, blob_id, ..] = parts.as_slice() else {
        return text(StatusCode::NOT_FOUND, "404 page not found");
    };
    let st = shared.lock();
    let acc = st
        .account_for(user, acc_id)
        .and_then(|a| st.account_list.get(a));
    if let Some(up) = acc.and_then(|a| a.unavailable.clone()) {
        drop(st);
        return problem(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({
                "type": "https://czl.net/jmap/gateway/upstream-unavailable", "status": 503, "code": 50320,
                "msg": "upstream_unavailable", "czlUpstream": up,
            }),
        );
    }
    let data = acc.and_then(|a| {
        st.blobs
            .get(&format!("{acc_id}/{blob_id}"))
            .cloned()
            .or_else(|| a.raw_message(blob_id))
    });
    drop(st);
    let Some(data) = data else {
        return text(StatusCode::NOT_FOUND, "404 page not found");
    };
    // 没指定类型时 Go 的 ResponseWriter 按内容嗅探; 这里只分文本与二进制。
    let content_type = match wanted_type.filter(|t| !t.is_empty()) {
        Some(t) => t.to_owned(),
        None if std::str::from_utf8(&data).is_ok() => "text/plain; charset=utf-8".to_owned(),
        None => "application/octet-stream".to_owned(),
    };
    response(StatusCode::OK, &content_type, data.into())
}

fn event_source(shared: &Arc<Shared>, user: usize) -> Response<Body> {
    let (tx, rx) = mpsc::channel(STREAM_BUFFER);
    let mut st = shared.lock();
    if st.closed {
        return text(StatusCode::SERVICE_UNAVAILABLE, "closed");
    }
    let entry = StreamEntry { user, tx };
    // 连上就推一次当前全部 state (与 Stalwart 一致): 客户端引导完到推送连上之间的变化不会漏掉。
    let grants = st
        .user_list
        .get(user)
        .map(|u| u.grants.clone())
        .unwrap_or_default();
    for g in grants {
        if let Some(acc) = st.account_list.get(g.acc) {
            entry.send(&acc.state_payload());
        }
    }
    st.next_stream += 1;
    let key = st.next_stream;
    st.streams.insert(key, entry);
    drop(st);

    let body = Body::Events(EventBody {
        first: Some(Bytes::from_static(b": connected\n\n")),
        rx,
        _guard: StreamGuard {
            shared: Arc::clone(shared),
            key,
        },
    });
    let mut resp = Response::new(body);
    let headers = resp.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

async fn read_body(mut body: Incoming) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let frame = frame.map_err(|e| e.to_string())?;
        if let Ok(data) = frame.into_data() {
            out.extend_from_slice(&data);
        }
    }
    Ok(out)
}

/// 同 Go 的 `http.Error`: 纯文本, 末尾换行。
fn text(status: StatusCode, msg: &str) -> Response<Body> {
    let mut resp = response(
        status,
        "text/plain; charset=utf-8",
        format!("{msg}\n").into(),
    );
    resp.headers_mut().insert(
        hyper::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

/// 同 Go 的 `json.NewEncoder(w).Encode`: 末尾换行。
fn json_response(status: StatusCode, v: &Value) -> Response<Body> {
    response(status, "application/json", encode(v))
}

fn problem(status: StatusCode, v: &Value) -> Response<Body> {
    response(status, "application/problem+json", encode(v))
}

fn encode(v: &Value) -> Bytes {
    let mut data = serde_json::to_vec(v).unwrap_or_default();
    data.push(b'\n');
    data.into()
}

fn response(status: StatusCode, content_type: &str, data: Bytes) -> Response<Body> {
    let mut resp = Response::new(Body::Full(Some(data)));
    *resp.status_mut() = status;
    if let Ok(v) = HeaderValue::from_str(content_type) {
        resp.headers_mut().insert(CONTENT_TYPE, v);
    }
    resp
}

/// 路径里的 %XX (Go 的 `r.URL.Path` 是解码过的)。
fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b, hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 响应体: 一次给全, 或推送流。
pub(super) enum Body {
    Full(Option<Bytes>),
    Events(EventBody),
}

pub(super) struct EventBody {
    first: Option<Bytes>,
    rx: mpsc::Receiver<Bytes>,
    _guard: StreamGuard,
}

/// 推送连接结束 (客户端断开、服务器关闭) 时从服务器的连接表里删掉自己。
struct StreamGuard {
    shared: Arc<Shared>,
    key: u64,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.shared.lock().streams.remove(&self.key);
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        match self.get_mut() {
            Self::Full(data) => Poll::Ready(data.take().map(|d| Ok(Frame::data(d)))),
            Self::Events(ev) => {
                if let Some(first) = ev.first.take() {
                    return Poll::Ready(Some(Ok(Frame::data(first))));
                }
                ev.rx
                    .poll_recv(cx)
                    .map(|item| item.map(|d| Ok(Frame::data(d))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        matches!(self, Self::Full(None))
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Full(Some(d)) => SizeHint::with_exact(d.len() as u64),
            Self::Full(None) => SizeHint::with_exact(0),
            Self::Events(_) => SizeHint::default(),
        }
    }
}
