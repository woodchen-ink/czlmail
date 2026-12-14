//! 把登录凭据接到 JMAP 客户端的认证接口 ([`jmap::Authenticator`])。
//!
//! 两种接法, 对应 Go 版的两种 HTTP 客户端:
//! - [`Watch`]: 会话建立后的每个请求 (同步、推送、附件) 都经过它 (Go 的 `auth.Watch` 包住的客户端)。
//!   401 与续期被拒都交给 `on_suspect`, 由会话守卫核实; 守卫核实前对 OAuth 调
//!   [`Credentials::mark_stale`] 强制续期 (Go 的 `suspectCredentials` 先 `MarkStale`)。
//! - 裸的 [`Credentials`]: 登录过程中的请求, 401 (密码填错) 由登录流程自己报错, 不触发核实;
//!   OAuth 的令牌被拒时下一次取头强制续期 ([`Credentials::mark_stale`])。

use crate::jmap;

use super::credentials::Credentials;
use super::error::AuthError;
use super::rejected::{Watch, token_rejected};

/// 取头失败: 授权服务器明确拒绝续期的是 [`jmap::AuthError::Rejected`], 其余 (断网、5xx、暂时不可用) 不算失效。
fn to_jmap(err: AuthError) -> jmap::AuthError {
    if token_rejected(&err) {
        jmap::AuthError::Rejected
    } else {
        jmap::AuthError::Unavailable(Box::new(err))
    }
}

impl jmap::Authenticator for Credentials {
    fn authorization(&self) -> jmap::AuthFuture<'_> {
        Box::pin(async move { Credentials::authorization(self).await.map_err(to_jmap) })
    }

    fn on_unauthorized(&self) {
        self.mark_stale();
    }
}

impl jmap::Authenticator for Watch {
    /// 不经 [`Watch::authorization`]: 续期被拒时 JMAP 客户端自己会调 [`Self::on_unauthorized`],
    /// 那里再发迹象就重复了。
    fn authorization(&self) -> jmap::AuthFuture<'_> {
        Box::pin(async move { self.credentials().authorization().await.map_err(to_jmap) })
    }

    fn on_unauthorized(&self) {
        self.suspect();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use jiff::{SignedDuration, Timestamp};

    use super::*;
    use crate::auth::tests::spawn_server;
    use crate::auth::{Config, Metadata, Token, TokenSource};
    use crate::jmap::{Authenticator, Client, JmapError};

    fn oauth(addr: std::net::SocketAddr, token: Token) -> Credentials {
        let cfg = Config {
            metadata: Metadata {
                token_endpoint: format!("http://{addr}/token"),
                ..Metadata::default()
            },
            client_id: "client".into(),
            redirect_uri: String::new(),
            scopes: Vec::new(),
            text: None,
        };
        let src: TokenSource = cfg.token_source(Some(token), None);
        Credentials::OAuth(Arc::new(src))
    }

    fn expired(refresh: &str) -> Token {
        Token {
            access_token: "old".into(),
            refresh_token: refresh.into(),
            expiry: Timestamp::now()
                .checked_add(SignedDuration::from_hours(-1))
                .ok(),
            ..Token::default()
        }
    }

    fn counted_watch(credentials: Credentials) -> (Arc<AtomicUsize>, Watch) {
        let n = Arc::new(AtomicUsize::new(0));
        let m = Arc::clone(&n);
        let watch = Watch::new(credentials, move || {
            m.fetch_add(1, Ordering::SeqCst);
        });
        (n, watch)
    }

    #[tokio::test]
    async fn basic_credentials_give_basic_header() {
        let c = Credentials::Basic {
            username: "Aladdin".into(),
            password: "open sesame".into(),
        };
        let h = Authenticator::authorization(&c).await.unwrap();
        assert_eq!(h.to_str().unwrap(), "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
        // 密码登录没有可续期的东西, 401 之后照旧。
        c.on_unauthorized();
        let h = Authenticator::authorization(&c).await.unwrap();
        assert_eq!(h.to_str().unwrap(), "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
    }

    /// 续期被授权服务器拒绝是 Rejected, 授权服务器 503 只是暂时拿不到。
    #[tokio::test]
    async fn refresh_failures_map_to_rejected_or_unavailable() {
        let srv = spawn_server(|_| (400, r#"{"error":"invalid_grant"}"#)).await;
        let c = oauth(srv.addr, expired("revoked"));
        assert!(matches!(
            Authenticator::authorization(&c).await,
            Err(jmap::AuthError::Rejected)
        ));
        srv.stop().await;

        let srv = spawn_server(|_| (503, "")).await;
        let c = oauth(srv.addr, expired("good"));
        assert!(matches!(
            Authenticator::authorization(&c).await,
            Err(jmap::AuthError::Unavailable(_))
        ));
        srv.stop().await;
    }

    /// 服务器拒绝了本地看来没过期的令牌: on_unauthorized 之后下一次取头强制续期 (Go 的 MarkStale)。
    #[tokio::test]
    async fn oauth_unauthorized_forces_refresh() {
        let refreshes = Arc::new(AtomicUsize::new(0));
        let r = Arc::clone(&refreshes);
        let srv = spawn_server(move |_| {
            r.fetch_add(1, Ordering::SeqCst);
            (
                200,
                r#"{"access_token":"a2","token_type":"bearer","refresh_token":"r2","expires_in":3600}"#,
            )
        })
        .await;
        let c = oauth(
            srv.addr,
            Token {
                access_token: "a1".into(),
                refresh_token: "r1".into(),
                expiry: Timestamp::now()
                    .checked_add(SignedDuration::from_hours(1))
                    .ok(),
                ..Token::default()
            },
        );
        let h = Authenticator::authorization(&c).await.unwrap();
        assert_eq!(h.to_str().unwrap(), "Bearer a1");
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);

        c.on_unauthorized();
        let h = Authenticator::authorization(&c).await.unwrap();
        assert_eq!(h.to_str().unwrap(), "Bearer a2");
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        srv.stop().await;
    }

    /// 经 JMAP 客户端: 会话地址回 401 时迹象只发一次; 续期被拒时请求不发出去, 迹象同样只发一次。
    #[tokio::test]
    async fn watch_reports_each_suspect_once_through_jmap_client() {
        let srv = spawn_server(|_| (401, "")).await;
        let (suspects, watch) = counted_watch(Credentials::Basic {
            username: "u".into(),
            password: "wrong".into(),
        });
        let res = Client::connect(
            &format!("http://{}/jmap/session", srv.addr),
            Arc::new(watch),
        )
        .await;
        assert!(
            matches!(res, Err(JmapError::Http { status: 401, .. })),
            "{:?}",
            res.err()
        );
        assert_eq!(suspects.load(Ordering::SeqCst), 1);
        srv.stop().await;

        let token_srv = spawn_server(|_| (400, r#"{"error":"invalid_grant"}"#)).await;
        let (suspects, watch) = counted_watch(oauth(token_srv.addr, expired("revoked")));
        let res = Client::connect("http://127.0.0.1:1/jmap/session", Arc::new(watch)).await;
        assert!(
            matches!(res, Err(JmapError::Auth(jmap::AuthError::Rejected))),
            "{:?}",
            res.err()
        );
        assert_eq!(suspects.load(Ordering::SeqCst), 1);
        token_srv.stop().await;
    }
}
