//! 登录 (Go `api_signin.go` / `api_signins.go` / `signins.go`): 应用专用密码与浏览器授权两种方式,
//! 主登录与附加登录 (设置 → 账户), 以及本领域所有界面方法的分发。
//!
//! 主入口是应用专用密码 (Basic): 任何 JMAP 服务器都支持; 账号走外部 SSO 时邮件服务器手里根本没有
//! 用户的主密码, 只认本地签发的应用专用密码, 绕一趟浏览器不增加安全性, 只增加失败点。
//! 浏览器授权 (RFC 9728 发现 → RFC 7591 动态注册 → PKCE + 回环重定向) 是次要入口;
//! 邮件服务器把认证交给外部 IdP 时可以直接向 IdP 授权 (「单点登录」, 需要 IdP 地址与客户端 ID)。
//!
//! 主登录沿用原来的入口 (SignIn / SignInWithPassword / RetrySession / SignOut), 附加登录的方法带上登录前缀 id;
//! 空 id 也指主登录, 界面因此可以对每个登录用同一套调用。

use std::sync::Arc;

use serde_json::Value;

use super::{
    App, Args,
    args::reply,
    signin_connect::Accept,
    state::{SignIn, not_signed_in, unknown_sign_in},
};
use crate::{
    AppError, AppResult, accountid, auth,
    config::{AUTH_OAUTH, AUTH_PASSWORD, Config, ConfigError},
};

/// 本领域要等服务器或计时的方法。
pub(super) const ASYNC_METHODS: &[&str] = &[
    "SignIn",
    "SignInWithPassword",
    "SignInAgainWithPassword",
    "SignInAgainOAuth",
    "AddSignInWithPassword",
    "AddSignInOAuth",
    "CancelSignIn",
    "DiscoverSignIn",
    "ProbeServer",
    "RemoveSignIn",
    "RetrySession",
    "RetrySignIn",
    "SignOut",
    "SignOutOf",
    "SyncNow",
    "GetMailSyncStatus",
    "OwnAddresses",
    "TakeOpenRequests",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    if !ASYNC_METHODS.contains(&method) {
        return None;
    }
    Some(call(app, method, args).await)
}

async fn call(app: &Arc<App>, method: &str, args: &Args) -> AppResult<Value> {
    let s = |i: usize| args.get::<Option<String>>(i).map(Option::unwrap_or_default);
    match method {
        "SignIn" => {
            app.oauth_sign_in(accountid::PRIMARY, false, &s(0)?, &s(1)?, &s(2)?)
                .await?;
        }
        "SignInWithPassword" => {
            app.password_sign_in(accountid::PRIMARY, false, &s(0)?, &s(1)?, &s(2)?)
                .await?;
        }
        "SignInAgainWithPassword" => {
            let id = s(0)?;
            app.sign_in_by_id(&id)?;
            app.password_sign_in(&id, false, &s(1)?, &s(2)?, &s(3)?)
                .await?;
            app.recorded(&id).await;
        }
        "SignInAgainOAuth" => {
            let id = s(0)?;
            app.sign_in_by_id(&id)?;
            app.oauth_sign_in(&id, false, &s(1)?, &s(2)?, &s(3)?)
                .await?;
            app.recorded(&id).await;
        }
        "AddSignInWithPassword" => {
            let (host, user, pass) = (s(0)?, s(1)?, s(2)?);
            let id = app
                .add_sign_in(NewSignIn::Password { host, user, pass })
                .await?;
            return reply(id);
        }
        "AddSignInOAuth" => {
            let (host, idp, client_id) = (s(0)?, s(1)?, s(2)?);
            let id = app
                .add_sign_in(NewSignIn::OAuth {
                    host,
                    idp,
                    client_id,
                })
                .await?;
            return reply(id);
        }
        "CancelSignIn" => app.sessions.cancel_flows(None),
        "DiscoverSignIn" => return reply(super::signin_hint::discover_sign_in(&s(0)?).await),
        "ProbeServer" => return reply(super::signin_hint::probe_server(&s(0)?).await?),
        "RemoveSignIn" => app.remove_sign_in_by_user(&s(0)?).await?,
        "RetrySession" => app.retry_sign_in(accountid::PRIMARY).await?,
        "RetrySignIn" => app.retry_sign_in(&s(0)?).await?,
        "SignOut" => app.sign_out_of(accountid::PRIMARY).await?,
        "SignOutOf" => {
            let id = s(0)?;
            app.sign_in_by_id(&id)?;
            app.sign_out_of(&id).await?;
        }
        "SyncNow" => app.sync_now(&s(0)?).await?,
        "GetMailSyncStatus" => return app.blocking(|a| reply(a.mail_sync_status())).await,
        "OwnAddresses" => return reply(app.own_addresses_sorted().await),
        "TakeOpenRequests" => return reply(app.take_open_requests()),
        _ => return Err(AppError::not_implemented(method)),
    }
    Ok(Value::Null)
}

/// 同一个服务器上的同一个用户已经登录过。
fn already_signed_in() -> AppError {
    AppError::new(2023, "this account is already signed in")
}

/// 重新登录附加登录时换成了另一个用户: 前缀下缓存的是原来那个人的数据。
fn different_account() -> AppError {
    AppError::new(
        2024,
        "this sign-in belongs to a different account; add the account as a new sign-in instead",
    )
}

fn same_identity(c: &Config, session_endpoint: &str, username: &str) -> bool {
    c.session_endpoint == session_endpoint && c.username.to_lowercase() == username.to_lowercase()
}

/// 添加登录的两种方式。
pub(super) enum NewSignIn {
    Password {
        host: String,
        user: String,
        pass: String,
    },
    OAuth {
        host: String,
        idp: String,
        client_id: String,
    },
}

/// 已缓存的客户端不能再用、要重新动态注册: 没注册过, 换了授权服务器或回调地址,
/// 或者注册时申报的权限与这次要申请的不同 (含没申报权限的旧注册)。
fn needs_registration(cfg: &Config, issuer: &str, redirect_uri: &str, scopes: &[String]) -> bool {
    cfg.client_id.is_empty()
        || cfg.redirect_uri != redirect_uri
        || cfg.issuer != issuer
        || cfg.client_scopes.as_deref() != Some(scopes)
}

impl App {
    /// 界面传来的登录前缀必须存在 (可能刚被移除)。
    pub(super) fn sign_in_by_id(&self, id: &str) -> AppResult<()> {
        match self.read_state().sign_in(id) {
            Some(_) => Ok(()),
            None => Err(unknown_sign_in(id)),
        }
    }

    /// 添加或重新登录成功: 附加登录跨设备同步刷新它的记录 (Go 的 `recordSignIn`)。
    async fn recorded(self: &Arc<Self>, id: &str) {
        let id = id.to_owned();
        let res = self
            .blocking(move |a| {
                a.record_sign_in(&id);
                Ok(())
            })
            .await;
        if let Err(err) = res {
            tracing::warn!(%err, "record sign-in");
        }
    }

    /// 用应用专用密码登录: 主登录、重新登录某个附加登录, 或 `is_new` 时添加新的附加登录。
    pub(super) async fn password_sign_in(
        self: &Arc<Self>,
        id: &str,
        is_new: bool,
        mail_host: &str,
        username: &str,
        password: &str,
    ) -> AppResult<()> {
        if mail_host.is_empty() || username.is_empty() || password.is_empty() {
            return Err(AppError::new(
                2051,
                "server, email and app password are all required",
            ));
        }
        let session_endpoint = auth::session_endpoint(mail_host)?;
        let cfg = Config {
            server_host: mail_host.to_owned(),
            auth_method: AUTH_PASSWORD.to_owned(),
            session_endpoint: session_endpoint.clone(),
            username: username.to_owned(),
            ..Config::default()
        };
        self.check_sign_in_target(id, is_new, &session_endpoint, username)?;

        // 先连通再落盘, 避免把错的密码写进密钥库。
        let credentials = auth::Credentials::Basic {
            username: username.to_owned(),
            password: password.to_owned(),
        };
        let accept = Accept {
            is_new,
            typed: username.to_owned(),
        };
        self.connect(id, cfg, credentials, Some(accept)).await?;

        // 密钥库条目按登录时输入的用户名存, 而不是服务器返回的 username:
        // 两者大小写或别名可能不同, 恢复会话时手里只有配置里的这个值。
        let saved = {
            let mut st = self.write_state();
            let si = st.sign_in_mut(id).ok_or_else(not_signed_in)?;
            username.clone_into(&mut si.cfg.username);
            si.cfg.clone()
        };
        self.finish_sign_in(id, is_new, saved)?;
        // 密钥库调用会阻塞 (Windows 上写后还要读回核对), 放到阻塞线程上做。
        let (username, password) = (username.to_owned(), password.to_owned());
        self.blocking(move |a| {
            Ok(a.credentials
                .save_password(&session_endpoint, &username, &password)?)
        })
        .await
    }

    /// 走浏览器授权登录: 主登录、重新登录某个附加登录, 或 `is_new` 时添加新的附加登录。
    /// 会打开浏览器并等到用户完成授权、取消 (`CancelSignIn`、开始了新的一次登录) 或超时。
    ///
    /// `idp` 与 `client_id` 为空时按邮件服务器公布的授权服务器走 (需要支持动态注册); 邮件服务器把认证交给外部 IdP 时
    /// 它自己的授权页只认本地密码, 这时直接向 IdP 授权, 由邮件服务器校验 IdP 签发的令牌。
    pub(super) async fn oauth_sign_in(
        self: &Arc<Self>,
        id: &str,
        is_new: bool,
        mail_host: &str,
        idp: &str,
        client_id: &str,
    ) -> AppResult<()> {
        if mail_host.is_empty() {
            return Err(AppError::new(2050, "mail server address is required"));
        }
        let session_endpoint = auth::session_endpoint(mail_host)?;
        let (generation, mut cancel) = self.sessions.begin_flow(id);
        let flow = FlowEnd {
            app: self,
            id,
            generation,
        };
        let authorized = async {
            let (idp, client_id) = (idp.trim(), client_id.trim());
            if idp.is_empty() != client_id.is_empty() {
                return Err(AppError::new(
                    2052,
                    "identity provider address and client ID must be provided together",
                ));
            }
            let metadata = if idp.is_empty() {
                auth::discover_for_resource(mail_host).await
            } else {
                auth::discover(idp).await
            }
            .inspect_err(
                |err| tracing::warn!(host = mail_host, idp, error = %err, "oauth discover failed"),
            )?;
            tracing::info!(issuer = %metadata.issuer, registration = !metadata.registration_endpoint.is_empty(), "oauth discovered");

            let (listener, redirect_uri) = auth::listen_loopback().await?;
            let mut cfg = self.oauth_start_config(id, is_new, &metadata.issuer, &redirect_uri)?;
            let scopes = metadata.scopes();
            // 复用已注册的客户端: 只有服务器、回环端口或要申请的权限变了时才重新注册,
            // 否则每次登录都会在服务器上堆一个新的客户端条目。
            if !client_id.is_empty() {
                client_id.clone_into(&mut cfg.client_id);
                cfg.redirect_uri.clone_from(&redirect_uri);
                cfg.client_scopes = None;
            } else if needs_registration(&cfg, &metadata.issuer, &redirect_uri, &scopes) {
                let info = auth::register(&metadata, &redirect_uri)
                    .await
                    .inspect_err(|err| tracing::warn!(error = %err, "oauth register failed"))?;
                tracing::info!(redirect = %redirect_uri, "oauth client registered");
                cfg.client_id = info.id;
                cfg.redirect_uri.clone_from(&redirect_uri);
                cfg.client_scopes = Some(scopes.clone());
            }
            mail_host.clone_into(&mut cfg.server_host);
            cfg.auth_method = AUTH_OAUTH.to_owned();
            cfg.issuer.clone_from(&metadata.issuer);
            cfg.session_endpoint.clone_from(&session_endpoint);
            cfg.scopes = Some(scopes);

            let weak = Arc::downgrade(self);
            let auth_cfg = auth::Config {
                metadata: metadata.clone(),
                client_id: cfg.client_id.clone(),
                redirect_uri: cfg.redirect_uri.clone(),
                scopes: cfg.scopes.clone().unwrap_or_default(),
                text: Some(Arc::new(move |s: &str| match weak.upgrade() {
                    Some(app) => app.t(s, &[]),
                    None => s.to_owned(),
                })),
            };
            let browser = self.sessions.browser(self.desktop_host()).ok_or_else(|| {
                AppError::from(auth::AuthError::OpenBrowser(std::io::Error::other(
                    "no browser",
                )))
            })?;
            let token = auth::authorize(
                &auth_cfg,
                listener,
                browser.as_ref(),
                std::future::pending(),
            )
            .await
            .inspect_err(|err| tracing::warn!(error = %err, "oauth authorize failed"))?;
            tracing::info!(
                refresh_token = !token.refresh_token.is_empty(),
                "oauth token received"
            );
            Ok::<_, AppError>((cfg, metadata, token))
        };
        // 用户点了取消、又开始了新的一次登录: 停在哪一步都放弃 (回环监听器随之关闭)。
        let (cfg, metadata, token) = tokio::select! {
            res = authorized => res?,
            _ = cancel.wait_for(|c| *c) => return Err(auth::AuthError::AuthorizeCancelled.into()),
        };

        // 先连通再落盘, 避免把一组用不了的凭据写进密钥库。
        let credentials = self.oauth_credentials(id, &cfg, metadata, token.clone());
        let accept = Accept {
            is_new,
            typed: String::new(),
        };
        self.connect(id, cfg, credentials, Some(accept))
            .await
            .inspect_err(
                |err| tracing::warn!(error = %err.error(), "oauth session connect failed"),
            )?;
        drop(flow);

        let connected = self
            .read_state()
            .sign_in(id)
            .map(|si| si.cfg.clone())
            .ok_or_else(not_signed_in)?;
        self.finish_sign_in(id, is_new, connected.clone())?;
        {
            let (id, issuer) = (id.to_owned(), connected.issuer.clone());
            self.blocking(move |a| Ok(a.credentials.save_token(&id, &issuer, &token.into())?))
                .await?;
        }
        tracing::info!(sign_in = id, username = %connected.username, "oauth sign-in complete");
        Ok(())
    }

    /// 授权起步用的配置: 已有登录用它自己的 (复用注册过的客户端); 新登录从空配置开始,
    /// 但借用已有登录在同一授权服务器、同一回调地址上注册过的客户端, 免得重复注册。
    fn oauth_start_config(
        &self,
        id: &str,
        is_new: bool,
        issuer: &str,
        redirect_uri: &str,
    ) -> AppResult<Config> {
        let f = self.config.load_file()?;
        if !is_new {
            return Ok(f.sign_in(id).cloned().unwrap_or_default());
        }
        let found = std::iter::once(&f.config)
            .chain(f.sign_ins.iter().map(|s| &s.config))
            .find(|c| {
                c.issuer == issuer && c.redirect_uri == redirect_uri && !c.client_id.is_empty()
            });
        Ok(found
            .map(|c| Config {
                issuer: c.issuer.clone(),
                client_id: c.client_id.clone(),
                redirect_uri: c.redirect_uri.clone(),
                client_scopes: c.client_scopes.clone(),
                ..Config::default()
            })
            .unwrap_or_default())
    }

    /// 分配一个新前缀并登录; 失败时撤掉这个登录与它可能已写进缓存的数据, 前缀作废。
    pub(super) async fn add_sign_in(self: &Arc<Self>, how: NewSignIn) -> AppResult<String> {
        let mut id = String::new();
        self.config.update_file(|f| {
            id = f.reserve_sign_in();
            Ok::<(), ConfigError>(())
        })?;
        // 先登记再连: 连上后同步回调里的账号 id 立刻就能被 route 找到。
        self.write_state()
            .extra
            .push(SignIn::new(&id, Config::default()));
        let res = match how {
            NewSignIn::Password { host, user, pass } => {
                self.password_sign_in(&id, true, &host, &user, &pass).await
            }
            NewSignIn::OAuth {
                host,
                idp,
                client_id,
            } => self.oauth_sign_in(&id, true, &host, &idp, &client_id).await,
        };
        if let Err(err) = res {
            let old = {
                let mut st = self.write_state();
                let old = st.sign_in_mut(&id).and_then(SignIn::stop);
                st.extra.retain(|s| s.id != id);
                old
            };
            if let Some(syncer) = old.and_then(|s| s.syncer()) {
                syncer.close().await;
            }
            let prefix = id.clone();
            if let Err(e) = self.blocking(move |a| a.forget_sign_in_data(&prefix)).await {
                tracing::warn!(sign_in = %id, error = %e, "clean up failed sign-in");
            }
            return Err(err);
        }
        tracing::info!(sign_in = %id, "sign-in added");
        self.emit(super::sync_events::EVENT_ACCOUNTS_CHANGED, Vec::new());
        self.recorded(&id).await;
        Ok(id)
    }

    /// 连服务器之前检查要登录的身份: 新登录不能与已有的重复, 重新登录附加登录不能换人。
    /// 这里比的是用户输入的用户名; 服务器返回的写法 (别名、大小写) 由 [`App::accept_identity`] 在连上之后再比一次。
    pub(super) fn check_sign_in_target(
        &self,
        id: &str,
        is_new: bool,
        session_endpoint: &str,
        username: &str,
    ) -> AppResult<()> {
        let f = self.config.load_file()?;
        if f.find(session_endpoint, username)
            .is_some_and(|found| is_new || found != id)
        {
            return Err(already_signed_in());
        }
        if !is_new && id != accountid::PRIMARY {
            let prev = f.sign_in(id).cloned().unwrap_or_default();
            if prev.configured() && !same_identity(&prev, session_endpoint, username) {
                return Err(different_account());
            }
        }
        Ok(())
    }

    /// 会话建立后、开始同步前确认登录到的身份 (见 `connect`)。
    pub(super) fn accept_identity(&self, id: &str, accept: &Accept, cfg: &Config) -> AppResult<()> {
        let typed = accept.typed.as_str();
        let clash = self.read_state().sign_ins().any(|other| {
            other.id != id
                && other.cfg.configured()
                && (same_identity(&other.cfg, &cfg.session_endpoint, &cfg.username)
                    || (!typed.is_empty()
                        && same_identity(&other.cfg, &cfg.session_endpoint, typed)))
        });
        if clash {
            return Err(already_signed_in());
        }
        if accept.is_new || id == accountid::PRIMARY {
            return Ok(());
        }
        let f = self.config.load_file()?;
        let prev = f.sign_in(id).cloned().unwrap_or_default();
        if prev.configured()
            && !same_identity(&prev, &cfg.session_endpoint, &cfg.username)
            && (typed.is_empty() || !same_identity(&prev, &cfg.session_endpoint, typed))
        {
            return Err(different_account());
        }
        Ok(())
    }

    /// 把连通了的登录写进配置。主登录写顶层字段, 附加登录写进 signIns。
    fn finish_sign_in(&self, id: &str, is_new: bool, mut cfg: Config) -> AppResult<()> {
        cfg.signed_out = false;
        self.config.update_file(|f| {
            if !is_new && id != accountid::PRIMARY && f.sign_in(id).is_none() {
                // 重新登录的过程中被移除了。
                return Err(unknown_sign_in(id));
            }
            f.put_sign_in(id, cfg);
            Ok(())
        })
    }
}

/// 授权流程结束时 (含出错、被丢弃) 清理仍属于本次流程的取消句柄。
struct FlowEnd<'a> {
    app: &'a App,
    id: &'a str,
    generation: u64,
}

impl Drop for FlowEnd<'_> {
    fn drop(&mut self) {
        self.app.sessions.end_flow(self.id, self.generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    #[test]
    fn registration_is_reused_only_for_same_server_port_and_scopes() {
        let scopes = vec!["openid".to_owned(), "offline_access".to_owned()];
        let cfg = Config {
            issuer: "https://mail.example.net".into(),
            client_id: "client".into(),
            redirect_uri: "http://127.0.0.1:47821/callback".into(),
            client_scopes: Some(scopes.clone()),
            ..Config::default()
        };
        let needs = |c: &Config, scopes: &[String]| {
            needs_registration(
                c,
                "https://mail.example.net",
                "http://127.0.0.1:47821/callback",
                scopes,
            )
        };
        assert!(!needs(&cfg, &scopes));
        assert!(needs(&Config::default(), &scopes));
        assert!(needs(&cfg, &scopes[..1]));
        assert!(needs_registration(
            &cfg,
            "https://idp.example.net",
            "http://127.0.0.1:47821/callback",
            &scopes
        ));
        assert!(needs_registration(
            &cfg,
            "https://mail.example.net",
            "http://127.0.0.1:47822/callback",
            &scopes
        ));
        // 旧版本注册的客户端没申报权限: 服务器不认它申请的权限, 重新注册一次。
        let legacy = Config {
            client_scopes: None,
            ..cfg.clone()
        };
        assert!(needs(&legacy, &scopes));
    }

    fn pw(endpoint: &str, user: &str) -> Config {
        Config {
            server_host: endpoint.to_owned(),
            auth_method: AUTH_PASSWORD.to_owned(),
            session_endpoint: endpoint.to_owned(),
            username: user.to_owned(),
            ..Config::default()
        }
    }

    const ONE: &str = "https://one/jmap";
    const TWO: &str = "https://two/jmap";

    fn with_config() -> TestApp {
        let t = TestApp::new();
        t.app
            .config
            .update_file(|f| {
                f.config = pw(ONE, "alice@one");
                f.add_sign_in(pw(TWO, "carol@two"));
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        {
            let mut st = t.app.write_state();
            st.primary = SignIn::new("", pw(ONE, "alice@one"));
            st.extra = vec![SignIn::new("s2", pw(TWO, "carol@two"))];
        }
        t
    }

    // 连服务器之前: 新登录不能重复已有的身份, 重新登录附加登录不能换人; 主登录照旧可以换人。
    #[test]
    fn test_check_sign_in_target() {
        let t = with_config();
        type Case<'a> = (&'a str, &'a str, bool, &'a str, &'a str, Option<u16>);
        let cases: [Case; 7] = [
            (
                "new, same as primary",
                "s3",
                true,
                ONE,
                "ALICE@one",
                Some(2023),
            ),
            (
                "new, same as extra",
                "s3",
                true,
                TWO,
                "carol@two",
                Some(2023),
            ),
            (
                "new, other user on a known server",
                "s3",
                true,
                ONE,
                "bob@one",
                None,
            ),
            ("again, same user", "s2", false, TWO, "Carol@two", None),
            (
                "again, other user",
                "s2",
                false,
                TWO,
                "dave@two",
                Some(2024),
            ),
            (
                "again, primary as extra's user",
                "",
                false,
                TWO,
                "carol@two",
                Some(2023),
            ),
            ("again, primary other user", "", false, ONE, "bob@one", None),
        ];
        for (name, id, is_new, endpoint, user, want) in cases {
            let got = t
                .app
                .check_sign_in_target(id, is_new, endpoint, user)
                .err()
                .map(|e| e.code);
            assert_eq!(got, want, "{name}");
        }
    }

    // 连上之后按服务器给的用户名再比一次: 浏览器授权事先不知道是谁, 用户名也可能是别名。
    #[test]
    fn test_accept_identity() {
        let t = with_config();
        let new = Accept {
            is_new: true,
            typed: String::new(),
        };
        let again = |typed: &str| Accept {
            is_new: false,
            typed: typed.to_owned(),
        };
        let code = |id: &str, a: &Accept, c: Config| {
            t.app.accept_identity(id, a, &c).err().map(|e| e.code)
        };
        assert_eq!(
            code("s3", &new, pw(ONE, "Alice@one")),
            Some(2023),
            "OAuth into the primary identity"
        );
        assert_eq!(code("s3", &new, pw(ONE, "bob@one")), None, "new user");
        assert_eq!(
            code("s2", &again(""), pw(TWO, "dave@two")),
            Some(2024),
            "re-auth as someone else"
        );
        // 用户输入的是别名, 服务器回的是正式地址: 两者有一个对得上即可。
        assert_eq!(
            code("s2", &again("carol@two"), pw(TWO, "carol.real@two")),
            None
        );
    }

    /// 参数不全、服务器地址不是 https 时在连服务器之前报错; 未知前缀报 2021。
    #[tokio::test]
    async fn sign_in_argument_errors_through_call() {
        let t = TestApp::new();
        let code = |r: AppResult<Value>| r.unwrap_err().code;
        assert_eq!(code(t.app.call("SignInWithPassword", vec![]).await), 2051);
        assert_eq!(
            code(
                t.app
                    .call(
                        "SignInWithPassword",
                        vec!["http://mail.example".into(), "a".into(), "b".into()]
                    )
                    .await
            ),
            3006
        );
        assert_eq!(code(t.app.call("SignIn", vec!["".into()]).await), 2050);
        assert_eq!(
            code(
                t.app
                    .call(
                        "SignIn",
                        vec![
                            "mail.example".into(),
                            "https://idp.example".into(),
                            "".into()
                        ]
                    )
                    .await
            ),
            2052
        );
        assert_eq!(code(t.app.call("SignOutOf", vec!["s9".into()]).await), 2021);
        assert_eq!(
            code(t.app.call("RemoveSignIn", vec!["s9".into()]).await),
            2021
        );
        assert_eq!(code(t.app.call("RetrySession", vec![]).await), 2002);
        assert_eq!(code(t.app.call("SyncNow", vec!["c".into()]).await), 2002);
        assert_eq!(
            t.app.call("CancelSignIn", vec![]).await.unwrap(),
            Value::Null
        );
        assert_eq!(
            t.app.call("GetMailSyncStatus", vec![]).await.unwrap(),
            serde_json::json!({"running": false, "done": 0, "total": 0, "error": "", "pending": []})
        );
        assert_eq!(
            t.app.call("OwnAddresses", vec![]).await.unwrap(),
            serde_json::json!([])
        );
    }
}
