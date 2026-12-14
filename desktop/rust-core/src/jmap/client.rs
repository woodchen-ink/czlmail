//! 客户端: 持有会话与认证, 发 API 请求。上传下载见 `blob`, 推送见 `push`。

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use bytes::Bytes;
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};

use crate::jmap::auth::{AuthError, Authenticator};
use crate::jmap::error::{JmapError, JmapResult, Problem};
use crate::jmap::limit::{Limiter, MAX_RETRIES, is_concurrency_limit};
use crate::jmap::request::Request;
use crate::jmap::response::Response;
use crate::jmap::session::Session;

/// 建立 TCP / TLS 连接的上限。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// API 与下载: 这么久收不到任何数据就算断了。不设整体超时: 大批 Email/get、几十 MB 的附件
/// 在慢网上可能要好几分钟。推送与上传用另一个不设读超时的 HTTP 客户端: reqwest 的读超时在
/// 收到响应头之前是一个不重置的计时 (从发请求起算), 慢网上传 50MB 的附件超过它就会被掐断。
const READ_TIMEOUT: Duration = Duration::from_secs(90);
/// 取会话资源的整体上限 (Go 版重读会话 30 秒)。
const SESSION_TIMEOUT: Duration = Duration::from_secs(30);
/// 失败响应只读这么多: 问题详情很小。
const PROBLEM_LIMIT: usize = 64 << 10;

/// JMAP 客户端。克隆是廉价的, 各克隆共用会话、认证与并发名额。
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("session_url", &self.inner.http.session_url)
            .finish_non_exhaustive()
    }
}

struct Inner {
    http: Http,
    session: RwLock<Arc<Session>>,
    limiter: Limiter,
}

/// 会话地址、认证与两个 HTTP 客户端; 还没有会话时 (连接时) 也要用它取会话。
pub(crate) struct Http {
    session_url: String,
    auth: Arc<dyn Authenticator>,
    /// API、会话、上传下载。
    pub(crate) client: reqwest::Client,
    /// 推送长连接与上传, 不设读超时 (推送的空闲检测由 EventSource 自己按选项做;
    /// 上传在请求体发完之前收不到任何数据, 见 [`READ_TIMEOUT`])。
    pub(crate) stream: reqwest::Client,
}

impl Http {
    fn new(session_url: &str, auth: Arc<dyn Authenticator>) -> JmapResult<Self> {
        Self::with_read_timeout(session_url, auth, READ_TIMEOUT)
    }

    fn with_read_timeout(
        session_url: &str,
        auth: Arc<dyn Authenticator>,
        read_timeout: Duration,
    ) -> JmapResult<Self> {
        Ok(Self {
            session_url: session_url.to_owned(),
            auth,
            client: build_http(Some(read_timeout))?,
            stream: build_http(None)?,
        })
    }

    /// 加上认证头发出请求。响应 401 或授权服务器拒绝续期时通知认证方 (见 [`Authenticator`])。
    pub(crate) async fn send(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> JmapResult<reqwest::Response> {
        let header = match self.auth.authorization().await {
            Ok(header) => header,
            Err(err) => {
                if matches!(err, AuthError::Rejected) {
                    self.auth.on_unauthorized();
                }
                return Err(JmapError::Auth(err));
            }
        };
        let resp = builder
            .header(AUTHORIZATION, header)
            .send()
            .await
            .map_err(JmapError::Transport)?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            self.auth.on_unauthorized();
        }
        Ok(resp)
    }

    async fn fetch_session(&self) -> JmapResult<Session> {
        let resp = self
            .send(self.client.get(&self.session_url).timeout(SESSION_TIMEOUT))
            .await?;
        if resp.status() != StatusCode::OK {
            return Err(http_error(resp).await);
        }
        let data = resp.bytes().await.map_err(JmapError::Transport)?;
        Session::parse(&data)
    }
}

fn build_http(read_timeout: Option<Duration>) -> JmapResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT);
    if let Some(timeout) = read_timeout {
        builder = builder.read_timeout(timeout);
    }
    builder.build().map_err(JmapError::Transport)
}

/// 把失败的响应读成 [`JmapError::Http`]: JSON 时带问题详情, 否则只有状态码。
pub(crate) async fn http_error(resp: reqwest::Response) -> JmapError {
    let status = resp.status().as_u16();
    let content_type = content_type(&resp);
    let body = read_limited(resp, PROBLEM_LIMIT).await.unwrap_or_default();
    JmapError::Http {
        status,
        problem: Problem::parse(&content_type, &body),
    }
}

pub(crate) fn content_type(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

/// 读响应体, 最多 `limit` 字节, 多的丢掉。
async fn read_limited(
    mut resp: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, reqwest::Error> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        let room = limit.saturating_sub(out.len());
        out.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

impl Client {
    /// 取会话资源并建立客户端。会话地址回非 200 时返回 [`JmapError::Http`], 带状态码。
    pub async fn connect(session_url: &str, auth: Arc<dyn Authenticator>) -> JmapResult<Self> {
        let http = Http::new(session_url, auth)?;
        let session = http.fetch_session().await?;
        Ok(Self::from_parts(http, session, Limiter::new()))
    }

    /// 用已有的会话建立客户端 (不发请求)。
    pub fn with_session(
        session_url: &str,
        auth: Arc<dyn Authenticator>,
        session: Session,
    ) -> JmapResult<Self> {
        let http = Http::new(session_url, auth)?;
        Ok(Self::from_parts(http, session, Limiter::new()))
    }

    fn from_parts(http: Http, session: Session, limiter: Limiter) -> Self {
        Self {
            inner: Arc::new(Inner {
                http,
                session: RwLock::new(Arc::new(session)),
                limiter,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_session_for_test(
        auth: Arc<dyn Authenticator>,
        session: Session,
        limiter: Limiter,
    ) -> Self {
        Self::with_session_for_test_timeout(auth, session, limiter, READ_TIMEOUT)
    }

    /// 同上, API 与下载的读超时换成 `read_timeout` (测上传不受它限制)。
    #[cfg(test)]
    pub(crate) fn with_session_for_test_timeout(
        auth: Arc<dyn Authenticator>,
        session: Session,
        limiter: Limiter,
        read_timeout: Duration,
    ) -> Self {
        let http = match Http::with_read_timeout("http://127.0.0.1:1/session", auth, read_timeout) {
            Ok(http) => http,
            Err(err) => panic!("build http client: {err:?}"),
        };
        Self::from_parts(http, session, limiter)
    }

    pub fn session_url(&self) -> &str {
        &self.inner.http.session_url
    }

    /// 当前会话。会话在运行中可能被替换 (重读会话), 不要长期持有。
    pub fn session(&self) -> Arc<Session> {
        Arc::clone(
            &self
                .inner
                .session
                .read()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// 换上新会话。
    pub fn set_session(&self, session: Session) {
        *self
            .inner
            .session
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(session);
    }

    /// 重新取一次会话资源, **不**换上: 调用方校验通过后再 [`Self::set_session`]。
    /// 在用的会话不能被超时后迟到的结果直接改写。
    pub async fn fetch_session(&self) -> JmapResult<Session> {
        self.inner.http.fetch_session().await
    }

    pub(crate) fn http(&self) -> &Http {
        &self.inner.http
    }

    /// 发一次请求。用到的能力不在会话里时不发, 返回 [`JmapError::UnsupportedCapability`]。
    /// 方法级错误不在这里提升, 由 [`Response::get`] / [`Response::into_checked`] 判断。
    pub async fn call(&self, request: &Request) -> JmapResult<Response> {
        let session = self.session();
        if let Some(uri) = request
            .using()
            .into_iter()
            .find(|uri| !session.has_capability(uri))
        {
            return Err(JmapError::UnsupportedCapability(uri.to_owned()));
        }
        let body = serde_json::to_vec(request).map_err(JmapError::Encode)?;
        let data = self.post_api(&session, Bytes::from(body)).await?;
        Response::parse(&data)
    }

    #[cfg(test)]
    pub(crate) async fn post_api_raw(&self, body: Bytes) -> JmapResult<Bytes> {
        let session = self.session();
        self.post_api(&session, body).await
    }

    #[cfg(test)]
    pub(crate) fn limiter_counts(&self) -> (usize, usize) {
        self.inner.limiter.counts()
    }

    /// 向 API 地址 POST, 占并发名额; 服务器回超限时退避重试 (见 `limit`)。
    async fn post_api(&self, session: &Session, body: Bytes) -> JmapResult<Bytes> {
        let max = usize::try_from(session.core().max_concurrent_requests).unwrap_or(usize::MAX);
        let limiter = &self.inner.limiter;
        let mut attempt = 0;
        loop {
            let permit = limiter.acquire(max).await;
            let builder = self
                .inner
                .http
                .client
                .post(&session.api_url)
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone());
            let resp = self.inner.http.send(builder).await?;
            let status = resp.status();
            if status == StatusCode::OK {
                // 名额占到响应体读完: 服务器写完响应才算这个请求结束。
                let data = resp.bytes().await.map_err(JmapError::Transport);
                drop(permit);
                return data;
            }
            if status != StatusCode::BAD_REQUEST {
                let err = http_error(resp).await;
                drop(permit);
                return Err(err);
            }
            // 问题详情很小, 读完再判断; 不是超限就原样交回调用方。
            let content_type = content_type(&resp);
            let problem = read_limited(resp, PROBLEM_LIMIT).await;
            drop(permit);
            let problem = problem.map_err(JmapError::Transport)?;
            if attempt < MAX_RETRIES && is_concurrency_limit(&content_type, &problem) {
                tokio::time::sleep(limiter.backoff(attempt)).await;
                attempt += 1;
                continue;
            }
            return Err(JmapError::Http {
                status: status.as_u16(),
                problem: Problem::parse(&content_type, &problem),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jmap::test_support::{TestAuth, serve, test_session};
    use crate::jmap::{
        Call, DataType, GetResponse, Mailbox, QueryResponse, SetResponse, capability, method_error,
        set_error,
    };
    use axum::{Json, Router, routing::post};
    use serde_json::{Value, json};

    /// 一个按请求内容作答的 API: 检查结果引用的写法, 按方法名回结果或错误。
    async fn api(Json(req): Json<Value>) -> Json<Value> {
        let mut responses = Vec::new();
        for call in req["methodCalls"].as_array().cloned().unwrap_or_default() {
            let (name, args, id) = (
                call[0].as_str().unwrap_or_default(),
                &call[1],
                call[2].clone(),
            );
            let resp = match name {
                "Mailbox/query" => {
                    json!(["Mailbox/query", {"accountId": "a", "queryState": "q", "ids": ["m1", "m2"], "position": 0, "total": 2}, id])
                }
                "Mailbox/get" => {
                    // 结果引用必须原样带到: 名称、调用 id、路径。
                    assert_eq!(
                        args["#ids"],
                        json!({"resultOf": "0", "name": "Mailbox/query", "path": "/ids"})
                    );
                    json!(["Mailbox/get", {"accountId": "a", "state": "s9", "list": [
                        {"id": "m1", "name": "Inbox", "role": "inbox"},
                        {"id": "m2", "name": "Archive", "role": null}
                    ], "notFound": []}, id])
                }
                "Email/changes" => json!(["error", {"type": "cannotCalculateChanges"}, id]),
                "Email/set" => {
                    json!(["Email/set", {"accountId": "a", "oldState": "1", "newState": "2",
                    "updated": {"e1": null},
                    "notUpdated": {"e2": {"type": "notFound"}},
                    "notDestroyed": {"e3": {"type": "forbidden", "description": "read-only"}}}, id])
                }
                "Core/echo" => json!(["Core/echo", {"using": req["using"]}, id]),
                _ => json!(["error", {"type": "unknownMethod"}, id]),
            };
            responses.push(resp);
        }
        Json(json!({"methodResponses": responses, "sessionState": "st2"}))
    }

    async fn client() -> Client {
        let base = serve(Router::new().route("/api", post(api))).await;
        let mut session = test_session(&format!("{base}/api"), "", "", "", 4);
        session.capabilities.insert(
            capability::MAIL.into(),
            serde_json::value::to_raw_value(&json!({})).unwrap(),
        );
        Client::with_session_for_test(Arc::new(TestAuth::default()), session, Limiter::new())
    }

    // 多个方法一次发出, 后一个用结果引用取前一个的 ids。
    #[tokio::test]
    async fn test_multiple_calls_with_result_reference() {
        let c = client().await;
        let mut req = Request::new();
        let q = req.invoke(Call::query(DataType::Mailbox, "a"));
        let g = req.invoke(Call::get(DataType::Mailbox, "a").ids_ref(q.ids()));
        let resp = c.call(&req).await.unwrap();
        assert_eq!(resp.session_state(), "st2");
        let query: QueryResponse = resp.get(&q).unwrap();
        assert_eq!(query.ids, vec!["m1", "m2"]);
        assert_eq!(query.total, Some(2));
        let got: GetResponse<Mailbox> = resp.get(&g).unwrap();
        assert_eq!(got.state, "s9");
        assert_eq!(got.list[0].role.as_deref(), Some("inbox"));
        assert_eq!(got.list[1].role, None);
        assert!(resp.into_checked().is_ok());
    }

    // using 自动收集, 核心能力总在; 会话里没有的能力不发请求。
    #[tokio::test]
    async fn test_using_and_unsupported_capability() {
        let c = client().await;
        let mut req = Request::new();
        let echo =
            req.invoke(Call::new("Core/echo", serde_json::Map::new()).requires(capability::MAIL));
        let got: Value = c.call(&req).await.unwrap().get(&echo).unwrap();
        assert_eq!(got["using"], json!([capability::CORE, capability::MAIL]));

        let mut req = Request::new();
        req.invoke(Call::get(DataType::CalendarEvent, "a"));
        match c.call(&req).await {
            Err(JmapError::UnsupportedCapability(uri)) => assert_eq!(uri, capability::CALENDARS),
            other => panic!("{other:?}"),
        }
    }

    // 方法级错误能被明确判断, 其它调用的结果照常可取。
    #[tokio::test]
    async fn test_method_error() {
        let c = client().await;
        let mut req = Request::new();
        let changes = req.invoke(Call::changes(DataType::Email, "a", "old", Some(500)));
        let q = req.invoke(Call::query(DataType::Mailbox, "a"));
        let resp = c.call(&req).await.unwrap();
        let err = resp.get::<Value>(&changes).unwrap_err();
        assert_eq!(
            err.method_error_type(),
            Some(method_error::CANNOT_CALCULATE_CHANGES)
        );
        assert_eq!(err.code(), 1103);
        assert!(resp.get::<QueryResponse>(&q).is_ok());
        let (id, first) = resp.first_method_error().unwrap().unwrap();
        assert_eq!(id, "0");
        assert!(first.is(method_error::CANNOT_CALCULATE_CHANGES));
        assert!(matches!(resp.into_checked(), Err(JmapError::Method(_))));
    }

    // /set 整体成功但部分项失败, 调用方能逐项看到。
    #[tokio::test]
    async fn test_set_partial_failure() {
        let c = client().await;
        let mut req = Request::new();
        let set = req.invoke(
            Call::set(DataType::Email, "a")
                .update("e1", json!({"keywords/$seen": true}))
                .update("e2", json!({"keywords/$seen": true}))
                .destroy(["e3"]),
        );
        let resp: SetResponse = c.call(&req).await.unwrap().get(&set).unwrap();
        assert!(resp.updated.contains_key("e1"));
        assert!(!resp.is_complete());
        let (id, err) = resp.first_error().unwrap();
        assert_eq!((id, err.error_type.as_str()), ("e2", set_error::NOT_FOUND));
        assert_eq!(resp.not_destroyed["e3"].to_string(), "forbidden: read-only");
    }

    // 响应里找不到调用时报形状错误, 不当成空结果。
    #[tokio::test]
    async fn test_missing_response() {
        let c = client().await;
        let mut req = Request::new();
        let q = req.invoke(Call::query(DataType::Mailbox, "a"));
        let resp = c.call(&req).await.unwrap();
        let other = Request::new().invoke(Call::get(DataType::Mailbox, "a"));
        assert!(matches!(
            resp.get::<Value>(&other),
            Err(JmapError::UnexpectedResponse(_))
        ));
        assert!(resp.get_named::<Value>(&q, "Mailbox/get").is_err());
    }

    // API 回非 200 时保留状态码, 401 通知认证方。
    #[tokio::test]
    async fn test_api_http_status() {
        let app = Router::new()
            .route(
                "/denied",
                post(|| async { axum::http::StatusCode::UNAUTHORIZED }),
            )
            .route(
                "/broken",
                post(|| async { (axum::http::StatusCode::BAD_GATEWAY, "upstream down") }),
            );
        let base = serve(app).await;
        let auth = Arc::new(TestAuth::default());
        for (path, want) in [("denied", 401), ("broken", 502)] {
            let session = test_session(&format!("{base}/{path}"), "", "", "", 4);
            let c = Client::with_session_for_test(auth.clone(), session, Limiter::new());
            let err = c.call(&Request::new()).await.unwrap_err();
            assert_eq!(err.status(), Some(want));
            assert_eq!(err.code(), 1102);
        }
        assert_eq!(auth.unauthorized(), 1);

        // 授权方拒绝续期时也通知, 请求不发出。
        let rejecting = Arc::new(TestAuth::rejecting());
        let session = test_session(&format!("{base}/broken"), "", "", "", 4);
        let c = Client::with_session_for_test(rejecting.clone(), session, Limiter::new());
        assert!(matches!(
            c.call(&Request::new()).await,
            Err(JmapError::Auth(AuthError::Rejected))
        ));
        assert_eq!(rejecting.unauthorized(), 1);
    }
}
