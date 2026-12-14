//! 测试用的本机 HTTP 服务与认证。

use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use reqwest::header::HeaderValue;
use serde_json::json;

use crate::jmap::auth::{AuthError, AuthFuture, Authenticator};
use crate::jmap::session::Session;

/// 固定的 Bearer 头, 记录取头与 401 通知的次数。
#[derive(Default)]
pub(crate) struct TestAuth {
    reject: bool,
    header_requests: AtomicUsize,
    unauthorized: AtomicUsize,
}

impl TestAuth {
    /// 每次取头都回「凭据被拒」。
    pub(crate) fn rejecting() -> Self {
        Self {
            reject: true,
            ..Self::default()
        }
    }

    pub(crate) fn header_requests(&self) -> usize {
        self.header_requests.load(Ordering::SeqCst)
    }

    pub(crate) fn unauthorized(&self) -> usize {
        self.unauthorized.load(Ordering::SeqCst)
    }
}

impl Authenticator for TestAuth {
    fn authorization(&self) -> AuthFuture<'_> {
        Box::pin(async move {
            self.header_requests.fetch_add(1, Ordering::SeqCst);
            if self.reject {
                return Err(AuthError::Rejected);
            }
            Ok(HeaderValue::from_static("Bearer test"))
        })
    }

    fn on_unauthorized(&self) {
        self.unauthorized.fetch_add(1, Ordering::SeqCst);
    }
}

/// 在本机随机端口起服务, 返回 `http://127.0.0.1:端口`。
pub(crate) async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

/// 只有核心能力的会话。
pub(crate) fn test_session(
    api: &str,
    upload: &str,
    download: &str,
    event_source: &str,
    max_concurrent: u64,
) -> Session {
    let raw = json!({
        "capabilities": {"urn:ietf:params:jmap:core": {"maxConcurrentRequests": max_concurrent}},
        "accounts": {"a": {"name": "a", "isPersonal": true, "accountCapabilities": {}}},
        "primaryAccounts": {},
        "username": "u",
        "apiUrl": api,
        "uploadUrl": upload,
        "downloadUrl": download,
        "eventSourceUrl": event_source,
        "state": "s1"
    });
    Session::parse(raw.to_string().as_bytes()).unwrap()
}
