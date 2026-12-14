//! 本文件回答一个问题: 一次失败是"凭据被拒绝"还是"暂时连不上"。
//!
//! 两者的后果完全不同: 前者重试多少次都没用, 必须让用户重新登录; 后者过一会儿自己会好,
//! 把用户踢回登录页是错的。判定只认服务器明确说出来的拒绝, 断网、超时、5xx 一律不算。

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, HeaderValue};

use super::credentials::Credentials;
use super::error::{AuthError, AuthResult};
use super::token_endpoint::TokenEndpointError;

/// `err` (或它的任一层原因) 是否表示授权服务器拒绝续期: 刷新令牌已失效、被撤销, 或客户端已被删除。
///
/// 取不到令牌的其它原因 (连不上授权服务器、5xx、授权服务器自称暂时不可用) 返回 false。
/// 沿原因链往下找, 同 Go 的 `errors.Is` / `errors.As`: 包了几层 (如 [`WatchError`]) 照样认得。
pub fn token_rejected(err: &(dyn Error + 'static)) -> bool {
    let mut cur = Some(err);
    while let Some(e) = cur {
        if matches!(
            e.downcast_ref::<AuthError>(),
            Some(AuthError::NoRefreshToken)
        ) {
            return true;
        }
        if let Some(te) = e.downcast_ref::<TokenEndpointError>() {
            return te.is_rejected();
        }
        cur = e.source();
    }
    false
}

/// 经 [`Watch::send`] 发请求的失败。
#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    /// 取认证头失败 (续期失败), 请求没有发出去。
    #[error("authorize request")]
    Auth(#[source] AuthError),
    #[error("send request")]
    Http(#[source] reqwest::Error),
}

/// 包住一个登录的凭据, 在出现"凭据可能失效"的迹象时调用 `on_suspect`。
///
/// 迹象有两种: 服务器回 401, 或续期令牌被授权服务器拒绝 (请求根本没发出去)。
/// 这只是迹象不是结论 —— 单次 401 可能来自中间代理, 由调用方再向会话地址核实一次。
/// `on_suspect` 在请求所在的任务上同步调用, 实现方不应阻塞。
///
/// 发请求的一方 (JMAP 客户端) 二选一:
/// - 直接用 [`Watch::send`];
/// - 自己发: 先 [`Watch::authorization`] 取头, 拿到响应后把状态码交给 [`Watch::observe_status`]。
#[derive(Clone)]
pub struct Watch {
    credentials: Credentials,
    on_suspect: Arc<dyn Fn() + Send + Sync>,
}

impl fmt::Debug for Watch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Watch")
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}

impl Watch {
    pub fn new(credentials: Credentials, on_suspect: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            credentials,
            on_suspect: Arc::new(on_suspect),
        }
    }

    /// 核实凭据时用 (OAuth 先 [`Credentials::mark_stale`] 强制续期)。
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// 这一次请求的认证头; 续期被拒时发出迹象。
    pub async fn authorization(&self) -> AuthResult<HeaderValue> {
        let res = self.credentials.authorization().await;
        if let Err(err) = &res
            && token_rejected(err)
        {
            self.suspect();
        }
        res
    }

    /// 看响应状态码: 只有 401 算迹象, 403、5xx 都不算。
    pub fn observe_status(&self, status: StatusCode) {
        if status == StatusCode::UNAUTHORIZED {
            self.suspect();
        }
    }

    /// 发出一次"凭据可能失效"的迹象。
    pub(super) fn suspect(&self) {
        (self.on_suspect)();
    }

    /// 加上认证头发出请求。连不上不算迹象。
    pub async fn send(
        &self,
        client: &reqwest::Client,
        mut req: reqwest::Request,
    ) -> Result<reqwest::Response, WatchError> {
        let auth = self.authorization().await.map_err(WatchError::Auth)?;
        req.headers_mut().insert(AUTHORIZATION, auth);
        let resp = client.execute(req).await.map_err(WatchError::Http)?;
        self.observe_status(resp.status());
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

    use jiff::{SignedDuration, Timestamp};

    use super::*;
    use crate::AppResult;
    use crate::auth::tests::spawn_server;
    use crate::auth::{Config, Metadata, Token, TokenSource, TokenStore};

    fn retrieve_error(status: u16, code: &str) -> AuthError {
        AuthError::Refresh(TokenEndpointError::Response {
            status,
            error_code: code.into(),
            error_description: String::new(),
        })
    }

    #[derive(Debug, thiserror::Error)]
    #[error("wrapped")]
    struct Wrapped(#[source] AuthError);

    #[test]
    fn test_token_rejected() {
        let timeout = std::io::Error::new(std::io::ErrorKind::TimedOut, "deadline exceeded");
        let refused = std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "dial tcp: connection refused",
        );
        let cases: Vec<(&str, Box<dyn Error>, bool)> = vec![
            (
                "刷新令牌失效",
                Box::new(retrieve_error(400, "invalid_grant")),
                true,
            ),
            (
                "客户端被删除",
                Box::new(retrieve_error(401, "invalid_client")),
                true,
            ),
            (
                "400 但没有标准错误码",
                Box::new(retrieve_error(400, "")),
                true,
            ),
            (
                "经 http.Client 包了一层",
                Box::new(WatchError::Auth(retrieve_error(400, "invalid_grant"))),
                true,
            ),
            (
                "没有刷新令牌",
                Box::new(Wrapped(AuthError::NoRefreshToken)),
                true,
            ),
            ("授权服务器 5xx", Box::new(retrieve_error(503, "")), false),
            (
                "授权服务器自称暂时不可用",
                Box::new(retrieve_error(400, "temporarily_unavailable")),
                false,
            ),
            (
                "授权服务器内部错误",
                Box::new(retrieve_error(400, "server_error")),
                false,
            ),
            (
                "授权服务器限流",
                Box::new(retrieve_error(429, "slow_down")),
                false,
            ),
            ("连不上", Box::new(refused), false),
            ("超时", Box::new(timeout), false),
            // Go 的 nil 用例在 Rust 里无从表达: 没有错误就不会调用。
        ];
        for (name, err, want) in cases {
            assert_eq!(token_rejected(err.as_ref()), want, "{name}");
        }
    }

    fn counter() -> (Arc<AtomicUsize>, impl Fn() + Send + Sync + 'static) {
        let n = Arc::new(AtomicUsize::new(0));
        let m = Arc::clone(&n);
        (n, move || {
            m.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn get(client: &reqwest::Client, url: &str) -> reqwest::Request {
        match client.get(url).build() {
            Ok(r) => r,
            Err(e) => panic!("build request: {e}"),
        }
    }

    // 只有 401 算凭据失效的迹象; 403、5xx 与连不上都不能触发。
    #[tokio::test]
    async fn test_watch_only_flags_unauthorized() {
        let status = Arc::new(AtomicU16::new(200));
        let s = Arc::clone(&status);
        let srv = spawn_server(move |_| (s.load(Ordering::SeqCst), "")).await;
        let url = format!("http://{}/", srv.addr);

        let (suspects, on_suspect) = counter();
        let watch = Watch::new(
            Credentials::Basic {
                username: "u".into(),
                password: "p".into(),
            },
            on_suspect,
        );
        let client = reqwest::Client::new();

        for (code, want) in [(200, 0), (403, 0), (500, 0), (502, 0), (401, 1)] {
            status.store(code, Ordering::SeqCst);
            suspects.store(0, Ordering::SeqCst);
            let resp = watch.send(&client, get(&client, &url)).await;
            assert!(
                resp.is_ok_and(|r| r.status().as_u16() == code),
                "status {code}"
            );
            assert_eq!(
                suspects.load(Ordering::SeqCst),
                want,
                "status {code}: onSuspect"
            );
        }

        srv.stop().await;
        suspects.store(0, Ordering::SeqCst);
        let res = watch.send(&client, get(&client, &url)).await;
        assert!(res.is_err(), "已关闭的服务器应当连不上");
        assert_eq!(
            suspects.load(Ordering::SeqCst),
            0,
            "连不上服务器被当成凭据失效"
        );
    }

    /// 起一个假的令牌端点, 返回用它续期的客户端配置。
    fn token_config(addr: std::net::SocketAddr) -> Config {
        Config {
            metadata: Metadata {
                token_endpoint: format!("http://{addr}/token"),
                ..Metadata::default()
            },
            client_id: "client".into(),
            redirect_uri: String::new(),
            scopes: Vec::new(),
            text: None,
        }
    }

    fn hours_from_now(h: i64) -> Option<Timestamp> {
        Timestamp::now()
            .checked_add(SignedDuration::from_hours(h))
            .ok()
    }

    fn watched(src: TokenSource) -> (Arc<AtomicUsize>, Watch) {
        let (suspects, on_suspect) = counter();
        (
            suspects,
            Watch::new(Credentials::OAuth(Arc::new(src)), on_suspect),
        )
    }

    // 访问令牌过期、刷新令牌被授权服务器拒绝: 请求发不出去, 必须被识别为凭据失效。
    #[tokio::test]
    async fn test_expired_token_with_rejected_refresh_is_flagged() {
        let srv = spawn_server(|_| (400, r#"{"error":"invalid_grant"}"#)).await;
        let expired = Token {
            access_token: "old".into(),
            refresh_token: "revoked".into(),
            expiry: hours_from_now(-1),
            ..Token::default()
        };
        let (suspects, watch) = watched(token_config(srv.addr).token_source(Some(expired), None));

        let client = reqwest::Client::new();
        let res = watch
            .send(&client, get(&client, "http://127.0.0.1:1/unused"))
            .await;
        match res {
            Err(err) => assert!(
                token_rejected(&err),
                "续期被拒应识别为凭据失效, 实际 {err:?}"
            ),
            Ok(_) => panic!("续期被拒时请求不应成功"),
        }
        assert_eq!(suspects.load(Ordering::SeqCst), 1);
    }

    // 授权服务器暂时故障时续期失败, 不能算凭据失效。
    #[tokio::test]
    async fn test_refresh_server_error_is_not_rejection() {
        let srv = spawn_server(|_| (503, "")).await;
        let expired = Token {
            access_token: "old".into(),
            refresh_token: "good".into(),
            expiry: hours_from_now(-1),
            ..Token::default()
        };
        let (suspects, watch) = watched(token_config(srv.addr).token_source(Some(expired), None));

        let client = reqwest::Client::new();
        let res = watch
            .send(&client, get(&client, "http://127.0.0.1:1/unused"))
            .await;
        match res {
            Err(err) => {
                assert!(
                    !token_rejected(&err),
                    "授权服务器 503 被当成凭据失效: {err:?}"
                );
            }
            Ok(_) => panic!("续期失败时请求不应成功"),
        }
        assert_eq!(suspects.load(Ordering::SeqCst), 0);
    }

    #[derive(Default)]
    struct MemoryStore(Mutex<Option<Token>>);

    impl TokenStore for MemoryStore {
        fn load(&self) -> AppResult<Option<Token>> {
            Ok(self.0.lock().ok().and_then(|t| t.clone()))
        }
        fn save(&self, token: &Token) -> AppResult<()> {
            if let Ok(mut t) = self.0.lock() {
                *t = Some(token.clone());
            }
            Ok(())
        }
    }

    // 令牌本地看还没过期时不续期; MarkStale 之后强制换一次, 新令牌(含轮换后的刷新令牌)要落盘。
    #[tokio::test]
    async fn test_mark_stale_forces_refresh_and_saves() {
        let refreshes = Arc::new(AtomicUsize::new(0));
        let sent = Arc::new(Mutex::new(Vec::<String>::new()));
        let (r, s) = (Arc::clone(&refreshes), Arc::clone(&sent));
        let srv = spawn_server(move |req| {
            r.fetch_add(1, Ordering::SeqCst);
            let body = String::from_utf8_lossy(&req.body).into_owned();
            if let Ok(mut s) = s.lock() {
                s.push(crate::auth::loopback::form_value(&body, "refresh_token"));
            }
            (
                200,
                r#"{"access_token":"a2","token_type":"bearer","refresh_token":"r2","expires_in":3600}"#,
            )
        })
        .await;

        let store = Arc::new(MemoryStore::default());
        let src = token_config(srv.addr).token_source(
            Some(Token {
                access_token: "a1".into(),
                refresh_token: "r1".into(),
                expiry: hours_from_now(1),
                ..Token::default()
            }),
            Some(Arc::clone(&store) as Arc<dyn TokenStore>),
        );

        let tok = src.token().await;
        assert!(
            tok.as_ref().is_ok_and(|t| t.access_token == "a1"),
            "未过期的令牌应直接复用: {tok:?}"
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);

        src.mark_stale();
        let tok = src.token().await;
        assert!(
            tok.as_ref().is_ok_and(|t| t.access_token == "a2"),
            "MarkStale 后应换新令牌: {tok:?}"
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        assert_eq!(
            sent.lock().map(|s| s.clone()).unwrap_or_default(),
            vec!["r1"]
        );
        let saved = store.load().ok().flatten();
        assert_eq!(
            saved.map(|t| t.refresh_token).as_deref(),
            Some("r2"),
            "轮换后的刷新令牌没有落盘"
        );

        let tok = src.token().await;
        assert!(tok.is_ok(), "换新之后不应再次续期: {tok:?}");
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    }

    /// 落盘要等一会儿的令牌库: 记下开始与完成的次数, 测并发的作废。
    #[derive(Default)]
    struct SlowStore {
        started: AtomicUsize,
        finished: AtomicUsize,
    }

    impl TokenStore for SlowStore {
        fn load(&self) -> AppResult<Option<Token>> {
            Ok(None)
        }
        fn save(&self, _token: &Token) -> AppResult<()> {
            self.started.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(300));
            self.finished.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    // 退出登录与续期并发: 作废等在途的落盘做完才返回 (之后删条目不会被写回), 作废之后续期的令牌不再落盘。
    #[tokio::test]
    async fn test_retire_waits_for_inflight_save_and_stops_saving() {
        let srv = spawn_server(|_| {
            (
                200,
                r#"{"access_token":"a2","token_type":"bearer","refresh_token":"r2","expires_in":3600}"#,
            )
        })
        .await;
        let store = Arc::new(SlowStore::default());
        let src = Arc::new(token_config(srv.addr).token_source(
            Some(Token {
                access_token: "a1".into(),
                refresh_token: "r1".into(),
                expiry: hours_from_now(-1),
                ..Token::default()
            }),
            Some(Arc::clone(&store) as Arc<dyn TokenStore>),
        ));

        let refreshing = tokio::spawn({
            let src = Arc::clone(&src);
            async move { src.token().await.map(|t| t.access_token) }
        });
        // 等落盘开始 (不按时间猜): 这时作废必须等它做完。
        while store.started.load(Ordering::SeqCst) == 0 {
            assert!(!refreshing.is_finished(), "续期没有落盘");
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Credentials::OAuth(Arc::clone(&src)).retire().await;
        assert_eq!(
            store.finished.load(Ordering::SeqCst),
            1,
            "作废返回时还有落盘在进行"
        );
        assert_eq!(
            refreshing.await.ok().and_then(Result::ok).as_deref(),
            Some("a2")
        );

        // 作废之后的续期照常取到令牌, 但不写密钥库。
        src.mark_stale();
        assert!(src.token().await.is_ok());
        assert_eq!(store.started.load(Ordering::SeqCst), 1, "作废之后又落盘了");
    }

    #[tokio::test]
    async fn test_no_refresh_token_is_rejection() {
        let cfg = Config {
            metadata: Metadata::default(),
            client_id: "client".into(),
            redirect_uri: String::new(),
            scopes: Vec::new(),
            text: None,
        };
        let src = cfg.token_source(
            Some(Token {
                access_token: "old".into(),
                expiry: hours_from_now(-1),
                ..Token::default()
            }),
            None,
        );
        match src.token().await {
            Err(err) => assert!(
                token_rejected(&err),
                "过期且没有刷新令牌应识别为凭据失效, 实际 {err:?}"
            ),
            Ok(_) => panic!("过期且没有刷新令牌不应取到令牌"),
        }
    }
}
