//! 测试里连这台服务器用的 Basic 认证 (Go 测试里的 `jmap.Client.WithBasicAuth`)。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::header::HeaderValue;

use crate::jmap::{AuthFuture, Authenticator};

/// 固定的 `Basic` 头, 不处理 401 (由测试自己断言)。
pub struct BasicAuth {
    header: String,
}

impl BasicAuth {
    pub fn new(username: &str, password: &str) -> Self {
        Self {
            header: format!(
                "Basic {}",
                STANDARD.encode(format!("{username}:{password}"))
            ),
        }
    }
}

impl Authenticator for BasicAuth {
    fn authorization(&self) -> AuthFuture<'_> {
        Box::pin(async move {
            HeaderValue::from_str(&self.header)
                .map_err(|err| crate::jmap::AuthError::Unavailable(Box::new(err)))
        })
    }

    fn on_unauthorized(&self) {}
}
