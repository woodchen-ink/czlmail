//! 给 JMAP 请求加的认证头: 应用专用密码走 Basic, 浏览器授权走 Bearer。

use std::fmt;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::header::HeaderValue;

use super::error::{AuthError, AuthResult};
use super::token::TokenSource;

/// 一个登录的凭据。
#[derive(Clone)]
pub enum Credentials {
    /// 登录名 + 应用专用密码。
    Basic { username: String, password: String },
    /// 自动续期的 OAuth 令牌。
    OAuth(Arc<TokenSource>),
}

/// 日志里不能出现密码。
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .finish_non_exhaustive(),
            Self::OAuth(src) => f.debug_tuple("OAuth").field(src).finish(),
        }
    }
}

impl Credentials {
    /// 这一次请求的 `Authorization` 头 (标为敏感, 不会出现在 Debug 输出里)。
    ///
    /// OAuth 的访问令牌过期或被 [`Credentials::mark_stale`] 标记时先续期; 续期失败原样返回,
    /// 由 [`super::token_rejected`] 判断是不是要重新登录。
    pub async fn authorization(&self) -> AuthResult<HeaderValue> {
        let raw = match self {
            // 同 Go 的 `Request.SetBasicAuth`: 标准 base64, 不转义。
            Self::Basic { username, password } => {
                format!(
                    "Basic {}",
                    STANDARD.encode(format!("{username}:{password}"))
                )
            }
            Self::OAuth(src) => {
                let tok = src.token().await?;
                format!("{} {}", tok.auth_type(), tok.access_token)
            }
        };
        let mut value = HeaderValue::from_str(&raw).map_err(|_| AuthError::InvalidHeader)?;
        value.set_sensitive(true);
        Ok(value)
    }

    /// 服务器拒绝了一个本地看来还有效的令牌: 下一次取头时强制续期。密码登录无事可做。
    pub fn mark_stale(&self) {
        if let Self::OAuth(src) = self {
            src.mark_stale();
        }
    }

    /// 退出、移除登录时在删密钥库条目之前调用: 之后的续期不再落盘, 在途的落盘做完才返回 (见 [`TokenSource::retire`])。
    pub async fn retire(&self) {
        if let Self::OAuth(src) = self {
            src.retire().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{Config, Metadata, Token};

    #[tokio::test]
    async fn basic_header() {
        let c = Credentials::Basic {
            username: "Aladdin".into(),
            password: "open sesame".into(),
        };
        let h = c.authorization().await.ok();
        assert_eq!(
            h.as_ref().and_then(|h| h.to_str().ok()),
            Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")
        );
        assert!(h.is_some_and(|h| h.is_sensitive()));
        assert!(!format!("{c:?}").contains("sesame"));
    }

    #[tokio::test]
    async fn bearer_header() {
        let cfg = Config {
            metadata: Metadata::default(),
            client_id: "client".into(),
            redirect_uri: String::new(),
            scopes: Vec::new(),
            text: None,
        };
        let src = cfg.token_source(
            Some(Token {
                access_token: "a1".into(),
                token_type: "bearer".into(),
                ..Token::default()
            }),
            None,
        );
        let c = Credentials::OAuth(Arc::new(src));
        let h = c.authorization().await.ok();
        assert_eq!(h.as_ref().and_then(|h| h.to_str().ok()), Some("Bearer a1"));
    }
}
