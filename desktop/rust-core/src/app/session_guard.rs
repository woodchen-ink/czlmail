//! 登录失效 (Go `session_guard.go`): 应用专用密码被撤销、OAuth 令牌续不了期、服务器不再认已保存的凭据。
//!
//! 判定标准只有一条 —— 服务器明确拒绝了凭据 (会话地址回 401, 或授权服务器拒绝续期)。
//! 断网、超时、5xx、403 都不算: 那些过一会儿自己会好, 同步循环照常退避重连。
//! 确认失效后停掉同步 (继续重试只会触发服务器的防爆破封禁)、提示用户; 配置、凭据、缓存库都不动,
//! 重新登录同一账号后接着用。共享账号与个人账号共用一份凭据, 所以失效是整个会话的事, 不分账号。

use std::{
    sync::{Arc, OnceLock, Weak, atomic::Ordering},
    time::Duration,
};

use reqwest::{StatusCode, header::AUTHORIZATION};
use serde_json::Value;

use super::{App, open_requests::SIGN_IN_ACTION_ID, state::not_signed_in};
use crate::{
    AppError, auth,
    config::{AUTH_OAUTH, Config},
    notify::Notification,
    syncer::Syncer,
};

/// 服务器拒绝了保存的凭据, 同步已停, 负载为带错误码的原因。
const EVENT_SIGN_IN_REQUIRED: &str = "session:sign-in-required";
/// 核实会话地址的上限。
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// 网关 Session 资源在用户没有任何上游邮箱时回的问题类型。
const NO_UPSTREAM_PROBLEM: &str = "https://czl.net/jmap/gateway/no-upstream";

/// 建立会话失败。`Credential` 是服务器明确拒绝了凭据, 重试无用, 需要用户重新登录;
/// 其余 (`Other`) 包括断网、服务器异常、403, 退避重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConnectError {
    Credential(AppError),
    Other(AppError),
}

impl ConnectError {
    pub(super) fn is_credential(&self) -> bool {
        matches!(self, Self::Credential(_))
    }

    pub(super) fn error(&self) -> &AppError {
        match self {
            Self::Credential(e) | Self::Other(e) => e,
        }
    }
}

impl From<AppError> for ConnectError {
    fn from(err: AppError) -> Self {
        Self::Other(err)
    }
}

impl From<ConnectError> for AppError {
    fn from(err: ConnectError) -> Self {
        match err {
            ConnectError::Credential(e) | ConnectError::Other(e) => e,
        }
    }
}

/// 配置还在但密钥库里的凭据没了 (被用户或系统清掉)。
pub(super) fn no_stored_credential() -> ConnectError {
    ConnectError::Credential(AppError::new(2020, "no stored credential"))
}

const MSG_2060: &str = "authentication failed: check the email address and app password (an SSO password will not work here)";

fn cannot_reach() -> ConnectError {
    ConnectError::Other(AppError::new(2062, "cannot reach mail server"))
}

/// 向会话地址发一次请求并归类结果, 会话可用时返回 `Ok`。请求不经会话守卫 (核实本身不能再引发核实)。
pub(super) async fn probe_session(
    cfg: &Config,
    credentials: &auth::Credentials,
) -> Result<(), ConnectError> {
    match tokio::time::timeout(PROBE_TIMEOUT, probe(cfg, credentials)).await {
        Ok(res) => res,
        Err(_) => Err(cannot_reach()),
    }
}

async fn probe(cfg: &Config, credentials: &auth::Credentials) -> Result<(), ConnectError> {
    let url = url::Url::parse(&cfg.session_endpoint).map_err(|err| {
        tracing::debug!(%err, "probe session: bad address");
        ConnectError::Other(AppError::new(2062, "invalid server address"))
    })?;
    let header = match credentials.authorization().await {
        Ok(h) => h,
        Err(err) => {
            if auth::token_rejected(&err) {
                return Err(ConnectError::Credential(AppError::new(
                    2065,
                    "sign-in expired: the stored token can no longer be renewed",
                )));
            }
            tracing::info!(error = %err, "probe session: no authorization");
            return Err(cannot_reach());
        }
    };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| cannot_reach())?;
    let resp = client
        .get(url)
        .header(AUTHORIZATION, header)
        .send()
        .await
        .map_err(|err| {
            tracing::info!(error = %err, "probe session");
            cannot_reach()
        })?;
    let oauth = cfg.auth_method == AUTH_OAUTH;
    match resp.status() {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED => Err(ConnectError::Credential(if oauth {
            // 邮件服务器把认证委托给外部 IdP 时只认 IdP 的令牌, 自己签发的令牌会被拒。
            AppError::new(
                2064,
                "the mail server rejected the OAuth token (HTTP 401); sign in with an app password instead",
            )
        } else {
            AppError::new(2060, MSG_2060)
        })),
        StatusCode::FORBIDDEN => {
            // czlmail 网关在用户还没有添加任何上游邮箱时回 403 problem JSON。
            if is_no_upstream_problem(resp).await {
                return Err(ConnectError::Other(AppError::new(
                    2066,
                    "the gateway has no mailbox yet; add one in the gateway admin",
                )));
            }
            // 登录时按凭据问题提示, 但不当作"登录失效": 403 也可能来自前置的防火墙或被禁用的权限。
            Err(ConnectError::Other(if oauth {
                AppError::new(
                    2064,
                    "the mail server rejected the OAuth token (HTTP 403); sign in with an app password instead",
                )
            } else {
                AppError::new(2060, MSG_2060)
            }))
        }
        StatusCode::NOT_FOUND => Err(ConnectError::Other(AppError::new(
            2061,
            "no JMAP service found at this server address",
        ))),
        other => Err(ConnectError::Other(AppError::new(
            2063,
            format!("mail server returned status {}", other.as_u16()),
        ))),
    }
}

/// 403 响应是否是网关的「还没有邮箱」。
async fn is_no_upstream_problem(resp: reqwest::Response) -> bool {
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if ct != "application/problem+json" && ct != "application/json" {
        return false;
    }
    let Ok(body) = resp.bytes().await else {
        return false;
    };
    let body = body.get(..body.len().min(64 << 10)).unwrap_or_default();
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("type")
                .and_then(Value::as_str)
                .map(|t| t == NO_UPSTREAM_PROBLEM)
        })
        .unwrap_or(false)
}

/// 会话守卫: 会话的每个请求出现 401 或续期被拒时由 [`auth::Watch`] 调用。
pub(super) struct Guard {
    pub(super) app: Weak<App>,
    pub(super) sign_in: String,
    pub(super) cfg: Config,
    pub(super) credentials: auth::Credentials,
    /// 会话建立后才有的同步器: 守卫据此判断迹象是否来自登录当前的会话。
    pub(super) syncer: OnceLock<Weak<Syncer>>,
}

impl Guard {
    /// 某个请求出现凭据失效的迹象时核实一次, 确认后才要求重新登录。在请求的任务上调用, 核实放到后台。
    /// OAuth 先强制续期: 令牌可能只是被服务端提前作废, 刷新令牌还能用; 续期也被拒才算失效。
    pub(super) fn suspect(self: &Arc<Self>) {
        let (Some(app), Some(syncer)) = (
            self.app.upgrade(),
            self.syncer.get().and_then(Weak::upgrade),
        ) else {
            // 登录过程中的 401 (密码填错) 由登录流程自己报错, 不归这里管。
            return;
        };
        let verifying = {
            let st = app.read_state();
            let Some(si) = st.sign_in(&self.sign_in) else {
                return;
            };
            if !is_current(si, &syncer) {
                return;
            }
            Arc::clone(&si.verifying)
        };
        if verifying
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            verifying.store(false, Ordering::Release);
            return;
        };
        let guard = Arc::clone(self);
        handle.spawn(async move {
            guard.credentials.mark_stale();
            let res = probe_session(&guard.cfg, &guard.credentials).await;
            verifying.store(false, Ordering::Release);
            match res {
                Err(err) if err.is_credential() => {
                    app.require_sign_in(&guard.sign_in, Some(&syncer), err.error().clone());
                }
                other => {
                    tracing::info!(probe = ?other.err(), "credentials still accepted after a rejected request");
                }
            }
        });
    }
}

/// 这个同步器是否属于登录当前的会话。
pub(super) fn is_current(si: &super::state::SignIn, syncer: &Arc<Syncer>) -> bool {
    si.session
        .as_ref()
        .and_then(|s| s.syncer())
        .is_some_and(|cur| Arc::ptr_eq(&cur, syncer))
}

impl App {
    /// 停掉这个登录的同步并提示用户重新登录。`syncer` 非空时只在它仍是该登录的当前会话时生效。
    pub(super) fn require_sign_in(
        &self,
        sign_in: &str,
        syncer: Option<&Arc<Syncer>>,
        reason: AppError,
    ) {
        let (first, username) = {
            let mut st = self.write_state();
            let Some(si) = st.sign_in_mut(sign_in) else {
                return;
            };
            // 用户已退出或移除的登录凭据本来就删了, 不算失效, 不提示重新登录。
            if syncer.is_some_and(|s| !is_current(si, s)) || si.signed_out {
                return;
            }
            si.stop();
            let first = si.reason.is_empty();
            si.reason = reason.to_string();
            (first, si.cfg.username.clone())
        };
        tracing::warn!(sign_in, %reason, "credentials rejected, sign-in required");
        self.emit(
            EVENT_SIGN_IN_REQUIRED,
            vec![Value::from(reason.to_string())],
        );
        // 窗口多半缩在托盘里, 只在界面上提示用户看不到。
        if first {
            self.send_notification(&Notification {
                title: self.t("登录已失效", &[]),
                body: self.t("{0} 需要重新登录后才能继续收发邮件", &[&username]),
                action_id: SIGN_IN_ACTION_ID.to_owned(),
            });
        }
    }
}

/// 认证期间登录被删掉、退出时 connect 放弃用的错误 (2002)。
pub(super) fn given_up() -> ConnectError {
    ConnectError::Other(not_signed_in())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU16;

    use axum::{Router, extract::State, routing::get};

    use super::*;
    use crate::{
        auth::{Metadata, Token},
        config::AUTH_PASSWORD,
        jmap::test_support::serve,
    };

    fn basic() -> auth::Credentials {
        auth::Credentials::Basic {
            username: "user@example.com".into(),
            password: "app-password".into(),
        }
    }

    fn cfg(endpoint: &str, method: &str) -> Config {
        Config {
            session_endpoint: endpoint.to_owned(),
            auth_method: method.to_owned(),
            ..Config::default()
        }
    }

    async fn status_server(status: Arc<AtomicU16>) -> String {
        async fn handler(State(s): State<Arc<AtomicU16>>) -> StatusCode {
            StatusCode::from_u16(s.load(Ordering::SeqCst)).unwrap()
        }
        serve(Router::new().route("/", get(handler)).with_state(status)).await
    }

    // 会话地址的应答决定是否算登录失效: 只有 401 算, 403/404/5xx 与连不上都不能把用户踢出登录。
    #[tokio::test]
    async fn test_probe_session_separates_credential_from_availability() {
        let status = Arc::new(AtomicU16::new(200));
        let base = status_server(Arc::clone(&status)).await;
        let url = format!("{base}/");
        let cases: [(u16, &str, Option<u16>, bool); 9] = [
            (200, AUTH_PASSWORD, None, false),
            (401, AUTH_PASSWORD, Some(2060), true),
            (401, AUTH_OAUTH, Some(2064), true),
            (403, AUTH_PASSWORD, Some(2060), false),
            (404, AUTH_PASSWORD, Some(2061), false),
            (429, AUTH_PASSWORD, Some(2063), false),
            (500, AUTH_PASSWORD, Some(2063), false),
            (502, AUTH_PASSWORD, Some(2063), false),
            (503, AUTH_PASSWORD, Some(2063), false),
        ];
        for (code, method, want, credential) in cases {
            status.store(code, Ordering::SeqCst);
            let res = probe_session(&cfg(&url, method), &basic()).await;
            match (res, want) {
                (Ok(()), None) => {}
                (Err(err), Some(want)) => {
                    assert_eq!(err.error().code, want, "HTTP {code} ({method})");
                    assert_eq!(err.is_credential(), credential, "HTTP {code} ({method})");
                }
                (res, want) => panic!("HTTP {code}: got {res:?}, want {want:?}"),
            }
        }
        let err = probe_session(&cfg("http://127.0.0.1:1/", AUTH_PASSWORD), &basic())
            .await
            .unwrap_err();
        assert_eq!(err.error().code, 2062);
        assert!(!err.is_credential(), "连不上服务器不算登录失效");
    }

    // OAuth: 邮件服务器根本没被请求到, 续期被授权服务器拒绝才算失效; 授权服务器故障不算。
    #[tokio::test]
    async fn test_probe_session_oauth_refresh() {
        let mail = status_server(Arc::new(AtomicU16::new(200))).await;
        let token_status = Arc::new(AtomicU16::new(400));
        async fn token(
            State(s): State<Arc<AtomicU16>>,
        ) -> (StatusCode, [(&'static str, &'static str); 1], &'static str) {
            (
                StatusCode::from_u16(s.load(Ordering::SeqCst)).unwrap(),
                [("content-type", "application/json")],
                r#"{"error":"invalid_grant"}"#,
            )
        }
        let idp = serve(
            Router::new()
                .route("/token", axum::routing::post(token))
                .with_state(Arc::clone(&token_status)),
        )
        .await;
        let creds = || {
            let cfg = auth::Config {
                metadata: Metadata {
                    token_endpoint: format!("{idp}/token"),
                    ..Metadata::default()
                },
                client_id: "client".into(),
                redirect_uri: String::new(),
                scopes: Vec::new(),
                text: None,
            };
            let expired = Token {
                access_token: "old".into(),
                refresh_token: "r".into(),
                expiry: jiff::Timestamp::now()
                    .checked_sub(jiff::SignedDuration::from_hours(1))
                    .ok(),
                ..Token::default()
            };
            auth::Credentials::OAuth(Arc::new(cfg.token_source(Some(expired), None)))
        };
        let c = cfg(&format!("{mail}/"), AUTH_OAUTH);
        let err = probe_session(&c, &creds()).await.unwrap_err();
        assert!(err.is_credential() && err.error().code == 2065, "{err:?}");

        token_status.store(503, Ordering::SeqCst);
        let err = probe_session(&c, &creds()).await.unwrap_err();
        assert!(!err.is_credential() && err.error().code == 2062, "{err:?}");
    }

    #[test]
    fn test_no_stored_credential_requires_sign_in() {
        assert!(no_stored_credential().is_credential());
        assert_eq!(no_stored_credential().error().code, 2020);
        assert!(!given_up().is_credential());
    }

    // 已退出的登录凭据本来就删了: 退避重试里读不到凭据不能当成登录失效弹提示。
    #[test]
    fn test_require_sign_in_ignores_signed_out() {
        let t = crate::app::testing::TestApp::with_sign_ins(&[(
            "s2",
            "https://b.example/jmap",
            "me@b",
        )]);
        t.app.write_state().extra[0].signed_out = true;
        t.app
            .require_sign_in("s2", None, no_stored_credential().error().clone());
        assert!(t.app.read_state().extra[0].reason.is_empty());
        assert!(t.events.names().is_empty());
    }
}
