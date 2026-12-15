//! EventSource 推送 (RFC 8620 §7.3)。不占 API 请求的并发名额。
//!
//! 流被对端正常关闭时 [`EventSource::next`] 返回 `Ok(None)`, 出错时返回错误; 两种情况都意味着推送已经断了,
//! 调用方必须同等对待 (重连后先做一次全账号同步: EventSource 没有断点续传, 断线期间的 StateChange 不会补发)。

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::ACCEPT;
use serde::Deserialize;

use crate::jmap::client::{Client, http_error};
use crate::jmap::error::{JmapError, JmapResult};
use crate::jmap::serde_util::null_default;

/// 单个事件 (连同未结束的一行) 的上限。StateChange 只有账号与 state, 远到不了这么大。
const MAX_EVENT_BYTES: usize = 1 << 20;

/// 对象状态变化: 账号 id → (类型名 → 新 state)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct StateChange {
    #[serde(default, deserialize_with = "null_default")]
    pub changed: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushEvent {
    State(StateChange),
    /// 服务器的心跳 (`event: ping`)。
    Ping,
}

/// 订阅选项。
#[derive(Debug, Clone, Default)]
pub struct EventSourceOptions {
    /// 订阅的类型名, 空为全部 (`*`)。
    pub types: Vec<String>,
    /// 请服务器每隔多少秒发一次 ping, 0 为不要 (服务器可以不理)。
    pub ping: u32,
    /// 收到一个 state 事件后由服务器关闭连接。
    pub close_after_state: bool,
    /// 这么久没收到任何数据 (连 ping 都没有) 就当作断开, 返回 [`JmapError::StreamIdle`]。
    /// None 为不检测 (与 Go 版相同, 只靠 TCP 发现断线)。服务器照办 ping 时可设为 ping 间隔的两三倍,
    /// 中间的 NAT / 代理悄悄掐掉连接时才能发现。
    pub idle_timeout: Option<Duration>,
}

/// 一条推送连接。丢弃即断开。
pub struct EventSource {
    resp: reqwest::Response,
    parser: SseParser,
    pending: VecDeque<PushEvent>,
    idle_timeout: Option<Duration>,
}

impl Client {
    /// 建立推送连接。地址取会话的 eventSourceUrl, 设好 types / ping / closeafter 三个查询参数
    /// (与 go-jmap 一样按查询参数覆盖模板里的占位), 非 200 时返回 [`JmapError::Http`]。
    pub async fn event_source(&self, options: &EventSourceOptions) -> JmapResult<EventSource> {
        let session = self.session();
        let target = event_source_url(&session.event_source_url, options)?;
        let http = self.http();
        let resp = http
            .send(http.stream.get(target).header(ACCEPT, "text/event-stream"))
            .await?;
        if resp.status() != StatusCode::OK {
            return Err(http_error(resp).await);
        }
        Ok(EventSource {
            resp,
            parser: SseParser::default(),
            pending: VecDeque::new(),
            idle_timeout: options.idle_timeout,
        })
    }
}

fn event_source_url(template: &str, options: &EventSourceOptions) -> JmapResult<reqwest::Url> {
    let mut url = reqwest::Url::parse(template).map_err(|err| {
        tracing::warn!(error = %err, "invalid eventSourceUrl");
        JmapError::InvalidUrl
    })?;
    let types = if options.types.is_empty() {
        "*".to_owned()
    } else {
        options.types.join(",")
    };
    let close_after = if options.close_after_state {
        "state"
    } else {
        "no"
    };
    let ours = [
        ("closeafter", close_after.to_owned()),
        ("ping", options.ping.to_string()),
        ("types", types),
    ];
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !ours.iter().any(|(name, _)| k == name))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .extend_pairs(ours);
    Ok(url)
}

impl EventSource {
    /// 下一个事件。流被服务器关闭时为 `Ok(None)`。
    pub async fn next(&mut self) -> JmapResult<Option<PushEvent>> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Ok(Some(event));
            }
            let read = self.resp.chunk();
            let chunk = match self.idle_timeout {
                Some(idle) => tokio::time::timeout(idle, read)
                    .await
                    .map_err(|_| JmapError::StreamIdle)?,
                None => read.await,
            }
            .map_err(JmapError::Transport)?;
            let Some(chunk) = chunk else {
                return Ok(None);
            };
            for event in self.parser.feed(&chunk)? {
                if let Some(event) = to_push_event(event)? {
                    self.pending.push_back(event);
                }
            }
        }
    }
}

/// state 事件解成 StateChange (解不开时与 go-jmap 一样整条流报错), ping 报心跳, 其它事件忽略。
fn to_push_event(event: SseEvent) -> JmapResult<Option<PushEvent>> {
    match event.event.as_str() {
        "state" => serde_json::from_str(&event.data)
            .map(|change| Some(PushEvent::State(change)))
            .map_err(JmapError::Decode),
        "ping" => Ok(Some(PushEvent::Ping)),
        _ => Ok(None),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SseEvent {
    event: String,
    data: String,
}

/// Server-Sent Events 的解析 (WHATWG HTML 的 event stream interpretation):
/// 行以 CRLF、LF 或 CR 结束, `:` 开头是注释, 空行派发事件, 多行 data 以换行连接。
#[derive(Default)]
struct SseParser {
    line: Vec<u8>,
    /// 上一块以 CR 结束: 下一块开头的 LF 属于同一个行尾。
    after_cr: bool,
    started: bool,
    event: String,
    data: String,
    has_data: bool,
}

impl SseParser {
    fn feed(&mut self, chunk: &[u8]) -> JmapResult<Vec<SseEvent>> {
        let mut out = Vec::new();
        let mut bytes = chunk;
        if !self.started && !bytes.is_empty() {
            self.started = true;
            bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        }
        for &b in bytes {
            if self.after_cr {
                self.after_cr = false;
                if b == b'\n' {
                    continue;
                }
            }
            match b {
                b'\n' | b'\r' => {
                    self.after_cr = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    if let Some(event) = self.process_line(&line) {
                        out.push(event);
                    }
                }
                _ => {
                    self.line.push(b);
                    if self.line.len() + self.data.len() > MAX_EVENT_BYTES {
                        return Err(JmapError::EventTooLarge);
                    }
                }
            }
        }
        Ok(out)
    }

    fn process_line(&mut self, line: &[u8]) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.first() == Some(&b':') {
            return None;
        }
        let line = String::from_utf8_lossy(line);
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line.as_ref(), ""),
        };
        match field {
            "event" => self.event = value.to_owned(),
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            // id / retry 对 JMAP 没有用: 没有断点续传, 重连间隔由调用方退避决定。
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        let event = std::mem::take(&mut self.event);
        let data = std::mem::take(&mut self.data);
        if !std::mem::take(&mut self.has_data) {
            return None;
        }
        Some(SseEvent {
            event: if event.is_empty() {
                "message".to_owned()
            } else {
                event
            },
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jmap::limit::Limiter;
    use crate::jmap::test_support::{TestAuth, serve, test_session};
    use axum::Router;
    use axum::body::Body;
    use axum::extract::{OriginalUri, State};
    use axum::routing::get;
    use bytes::Bytes;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    fn events(chunks: &[&[u8]]) -> Vec<SseEvent> {
        let mut p = SseParser::default();
        chunks.iter().flat_map(|c| p.feed(c).unwrap()).collect()
    }

    fn ev(event: &str, data: &str) -> SseEvent {
        SseEvent {
            event: event.into(),
            data: data.into(),
        }
    }

    #[test]
    fn test_sse_parse() {
        // 注释、BOM、事件名与数据、多行数据。
        assert_eq!(
            events(&[
                b"\xEF\xBB\xBF: hello\n\nevent: state\ndata: {\"a\":1}\n\ndata: x\ndata:y\n\n"
            ]),
            vec![ev("state", "{\"a\":1}"), ev("message", "x\ny")]
        );
        // 行尾可以是 CRLF / CR, 也可以跨块断开。
        assert_eq!(
            events(&[
                b"event: ping\r",
                b"\ndata: {}\r",
                b"\r",
                b"event:state\rdata:1\r\r"
            ]),
            vec![ev("ping", "{}"), ev("state", "1")]
        );
        // 没有 data 的事件不派发; 事件名在派发后重置。
        assert_eq!(
            events(&[b"event: state\n\ndata: z\n\n"]),
            vec![ev("message", "z")]
        );
        // 没有结束的事件不派发。
        assert!(events(&[b"event: state\ndata: {}\n"]).is_empty());
    }

    #[test]
    fn test_sse_event_too_large() {
        let mut p = SseParser::default();
        let big = vec![b'a'; MAX_EVENT_BYTES + 1];
        assert!(matches!(p.feed(&big), Err(JmapError::EventTooLarge)));
    }

    #[test]
    fn test_to_push_event() {
        let change = to_push_event(ev(
            "state",
            r#"{"@type":"StateChange","changed":{"a":{"Email":"s2","Mailbox":"s3"}}}"#,
        ))
        .unwrap();
        let Some(PushEvent::State(change)) = change else {
            panic!("{change:?}")
        };
        assert_eq!(change.changed["a"]["Email"], "s2");
        assert_eq!(
            to_push_event(ev("ping", r#"{"interval":30}"#)).unwrap(),
            Some(PushEvent::Ping)
        );
        assert_eq!(to_push_event(ev("message", "x")).unwrap(), None);
        assert!(matches!(
            to_push_event(ev("state", "{bad")),
            Err(JmapError::Decode(_))
        ));
    }

    #[test]
    fn test_event_source_url() {
        let opts = EventSourceOptions {
            ping: 30,
            ..Default::default()
        };
        let url = event_source_url(
            "https://h/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
            &opts,
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://h/jmap/eventsource/?closeafter=no&ping=30&types=*"
        );
        let opts = EventSourceOptions {
            types: vec!["Email".into(), "Mailbox".into()],
            close_after_state: true,
            ..Default::default()
        };
        let url = event_source_url("https://h/es?x=1", &opts).unwrap();
        assert_eq!(
            url.as_str(),
            "https://h/es?x=1&closeafter=state&ping=0&types=Email%2CMailbox"
        );
        assert!(matches!(
            event_source_url("not a url", &opts),
            Err(JmapError::InvalidUrl)
        ));
    }

    type Feed = Arc<Mutex<Option<mpsc::Receiver<Result<Bytes, std::io::Error>>>>>;

    // 连上推送, 逐个收到 ping 与 state; 服务器关流时返回 None。
    #[tokio::test]
    async fn test_event_source_stream() {
        let (tx, rx) = mpsc::channel(8);
        let feed: Feed = Arc::new(Mutex::new(Some(rx)));
        let seen_query = Arc::new(Mutex::new(String::new()));
        let app =
            Router::new()
                .route(
                    "/es",
                    get(
                        |State((feed, seen)): State<(Feed, Arc<Mutex<String>>)>,
                         uri: OriginalUri| async move {
                            *seen.lock().unwrap() = uri.query().unwrap_or_default().to_owned();
                            let rx = feed.lock().unwrap().take().unwrap();
                            ([("content-type", "text/event-stream")], channel_body(rx))
                        },
                    ),
                )
                .with_state((feed, seen_query.clone()));
        let base = serve(app).await;
        let session = test_session("", "", "", &format!("{base}/es?types={{types}}"), 4);
        let c =
            Client::with_session_for_test(Arc::new(TestAuth::default()), session, Limiter::new());

        tx.send(Ok(Bytes::from_static(
            b": hi\n\nevent: ping\ndata: {\"interval\":30}\n\nevent: st",
        )))
        .await
        .unwrap();
        let mut es = c
            .event_source(&EventSourceOptions {
                ping: 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(*seen_query.lock().unwrap(), "closeafter=no&ping=30&types=*");
        assert_eq!(es.next().await.unwrap(), Some(PushEvent::Ping));
        tx.send(Ok(Bytes::from_static(
            b"ate\ndata: {\"changed\":{\"a\":{\"Email\":\"9\"}}}\n\n",
        )))
        .await
        .unwrap();
        let Some(PushEvent::State(change)) = es.next().await.unwrap() else {
            panic!("want state")
        };
        assert_eq!(change.changed["a"]["Email"], "9");
        drop(tx);
        assert_eq!(es.next().await.unwrap(), None);
    }

    // 约定时间内没有任何数据时当作断开。
    #[tokio::test]
    async fn test_event_source_idle() {
        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
        let feed: Feed = Arc::new(Mutex::new(Some(rx)));
        let app = Router::new()
            .route(
                "/es",
                get(|State(feed): State<Feed>| async move {
                    let rx = feed.lock().unwrap().take().unwrap();
                    channel_body(rx)
                }),
            )
            .with_state(feed);
        let base = serve(app).await;
        let session = test_session("", "", "", &format!("{base}/es"), 4);
        let c =
            Client::with_session_for_test(Arc::new(TestAuth::default()), session, Limiter::new());
        let mut es = c
            .event_source(&EventSourceOptions {
                idle_timeout: Some(Duration::from_millis(100)),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(matches!(es.next().await, Err(JmapError::StreamIdle)));
        drop(tx);
    }

    // 推送地址回非 200 时带状态码报错。
    #[tokio::test]
    async fn test_event_source_status() {
        let app = Router::new().route(
            "/es",
            get(|| async { axum::http::StatusCode::SERVICE_UNAVAILABLE }),
        );
        let base = serve(app).await;
        let session = test_session("", "", "", &format!("{base}/es"), 4);
        let c =
            Client::with_session_for_test(Arc::new(TestAuth::default()), session, Limiter::new());
        let err = c
            .event_source(&EventSourceOptions::default())
            .await
            .err()
            .unwrap();
        assert_eq!(err.status(), Some(503));
    }

    /// 把通道变成响应体用的 Stream: 测试按需往推送流里写数据, 丢弃发送端即关流。
    fn channel_body(rx: mpsc::Receiver<Result<Bytes, std::io::Error>>) -> Body {
        Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        }))
    }
}
