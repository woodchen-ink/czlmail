//! 授权码 + PKCE + 回环重定向 (RFC 8252)。

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::config::Config;
use super::encode::{encode_values, html_escape};
use super::error::{AuthError, AuthResult};
use super::loopback::{Request, form_value, read_request, write_response};
use super::token::Token;
use super::token_endpoint::retrieve_token;

/// 等待用户在浏览器里完成授权的上限。
/// 给得宽松: 用户可能要先登录、过二次验证, 甚至去翻手机上的验证码。
const AUTHORIZE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// 换令牌自己的超时: 授权等待还剩几分钟, 令牌端点卡住时界面会一直停在"请在浏览器中完成授权"。
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// 优先尝试的回环端口。
///
/// RFC 8252 要求服务器在匹配回环重定向时忽略端口, 但并非所有实现都照做。
/// 固定候选端口使得 client_id 可以连同 redirect_uri 一起缓存, 常规情况下
/// 后续登录不必重新注册客户端。全部被占用时退回系统分配的临时端口。
const LOOPBACK_PORTS: [u16; 4] = [47821, 47822, 47823, 47824];

/// 宿主提供的浏览器能力。
///
/// 桌面端交给系统浏览器; iOS 换成应用内的认证会话 —— 跳去 Safari 时本程序被挂起,
/// 回环端口收不到回调。
pub trait Browser: Send + Sync {
    /// 打开授权页。
    fn open(&self, url: &str) -> std::io::Result<()>;

    /// 回环端口收到回调后关闭授权页。系统浏览器关不了, 桌面端不用实现。
    fn close(&self) {}

    /// 非空时, 回环端口收到回调后把浏览器重定向到这里 (而不是显示"可以关闭这个页面")。
    /// Android 设为本程序的 scheme: 授权页在系统浏览器里, 后台的程序没法自己回到前台,
    /// 由浏览器跟随这次跳转 (源自用户提交授权的导航, 浏览器放行) 把本程序带回来。
    fn return_url(&self) -> Option<String> {
        None
    }
}

/// 在回环地址上绑定一个端口, 返回监听器与对应的 redirect_uri。
///
/// 优先使用固定候选端口, 便于复用已注册的 client_id; 全部被占用时退回临时端口,
/// 此时调用方需要为新的 redirect_uri 重新注册客户端。
pub async fn listen_loopback() -> AuthResult<(TcpListener, String)> {
    for port in LOOPBACK_PORTS {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return Ok((listener, format!("http://127.0.0.1:{port}/callback")));
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(AuthError::BindLoopback)?;
    let port = listener
        .local_addr()
        .map_err(AuthError::BindLoopback)?
        .port();
    Ok((listener, format!("http://127.0.0.1:{port}/callback")))
}

/// 打开浏览器完成授权码流程, 返回令牌。
///
/// 授权码交给本机监听的回环地址而不是自定义 URL scheme: 自定义 scheme 可以被同机
/// 的其它应用抢注, 回环地址则由操作系统保证只有绑定该端口的进程能收到。
///
/// `cancelled` 完成即放弃 (用户点了取消、又开始了新的一次登录), 报 3021; 超过 5 分钟同样报 3021。
/// 丢弃返回的 future 也会立即关掉回环服务器。
pub async fn authorize(
    cfg: &Config,
    listener: TcpListener,
    browser: &dyn Browser,
    cancelled: impl Future<Output = ()>,
) -> AuthResult<Token> {
    let state = random_string()?;
    let verifier = random_string()?;
    let auth_url = auth_code_url(cfg, &state, &verifier);

    let (tx, mut rx) = mpsc::channel(1);
    let callback = Arc::new(Callback {
        want_state: state,
        return_url: browser.return_url(),
        cfg: cfg.clone(),
        out: tx,
    });
    // 返回或被丢弃时停止服务: 中止监听任务会连带中止它名下的连接。
    let server = AbortOnDrop(tokio::spawn(serve(listener, callback)));

    browser.open(&auth_url).map_err(AuthError::OpenBrowser)?;
    let _close = CloseOnDrop(browser);

    tokio::pin!(cancelled);
    let code = tokio::select! {
        () = &mut cancelled => return Err(AuthError::AuthorizeCancelled),
        () = tokio::time::sleep(AUTHORIZE_TIMEOUT) => return Err(AuthError::AuthorizeCancelled),
        res = rx.recv() => match res {
            Some(res) => res?,
            None => return Err(AuthError::AuthorizeCancelled),
        },
    };
    drop(server);

    let params = exchange_params(cfg, &code, &verifier);
    let exchange = retrieve_token(&cfg.metadata.token_endpoint, &cfg.client_id, &params);
    tokio::select! {
        () = &mut cancelled => Err(AuthError::AuthorizeCancelled),
        res = tokio::time::timeout(EXCHANGE_TIMEOUT, exchange) => match res {
            Ok(res) => res.map_err(AuthError::Exchange),
            Err(_) => Err(AuthError::AuthorizeCancelled),
        },
    }
}

fn exchange_params<'a>(
    cfg: &'a Config,
    code: &'a str,
    verifier: &'a str,
) -> Vec<(&'a str, &'a str)> {
    let mut params = vec![("grant_type", "authorization_code"), ("code", code)];
    if !cfg.redirect_uri.is_empty() {
        params.push(("redirect_uri", cfg.redirect_uri.as_str()));
    }
    params.push(("code_verifier", verifier));
    params
}

/// 授权页地址, 参数与 x/oauth2 的 `AuthCodeURL(state, AccessTypeOffline, S256ChallengeOption)` 相同。
fn auth_code_url(cfg: &Config, state: &str, verifier: &str) -> String {
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let scope = cfg.scopes.join(" ");
    let mut params = vec![
        ("response_type", "code"),
        ("client_id", cfg.client_id.as_str()),
    ];
    if !cfg.redirect_uri.is_empty() {
        params.push(("redirect_uri", cfg.redirect_uri.as_str()));
    }
    if !scope.is_empty() {
        params.push(("scope", scope.as_str()));
    }
    params.push(("state", state));
    params.push(("access_type", "offline"));
    params.push(("code_challenge_method", "S256"));
    params.push(("code_challenge", challenge.as_str()));

    let endpoint = &cfg.metadata.authorization_endpoint;
    let sep = if endpoint.contains('?') { '&' } else { '?' };
    format!("{endpoint}{sep}{}", encode_values(&params))
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct CloseOnDrop<'a>(&'a dyn Browser);

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct Callback {
    want_state: String,
    return_url: Option<String>,
    cfg: Config,
    out: mpsc::Sender<AuthResult<String>>,
}

async fn serve(listener: TcpListener, callback: Arc<Callback>) {
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    conns.spawn(handle_conn(stream, Arc::clone(&callback)));
                }
            }
            // 回收已结束的连接任务。
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
}

async fn handle_conn(mut stream: TcpStream, callback: Arc<Callback>) {
    let Some(req) = read_request(&mut stream).await else {
        return;
    };
    let (page, result) = callback.handle(&req);
    if let Some(result) = result {
        // 只认第一次回调; 之后的请求照样回页面, 结果丢掉 (同 Go 的容量为 1 的通道)。
        let _ = callback.out.try_send(result);
    }
    let _ = match page {
        Page::NotFound => {
            write_response(
                &mut stream,
                404,
                &[("Content-Type", "text/plain; charset=utf-8")],
                b"404 page not found\n",
            )
            .await
        }
        Page::Redirect(to) => write_response(&mut stream, 302, &[("Location", &to)], b"").await,
        Page::Html(html) => {
            write_response(
                &mut stream,
                200,
                &[("Content-Type", "text/html; charset=utf-8")],
                html.as_bytes(),
            )
            .await
        }
    };
}

#[derive(Debug, PartialEq, Eq)]
enum Page {
    NotFound,
    Redirect(String),
    Html(String),
}

impl Callback {
    /// 处理一次请求, 返回要回的页面与 (若是回调) 授权结果。
    fn handle(&self, req: &Request) -> (Page, Option<AuthResult<String>>) {
        if req.path() != "/callback" {
            return (Page::NotFound, None);
        }
        let t = |s: &str| self.cfg.t(s);
        let q = req.query();

        let error = form_value(q, "error");
        if !error.is_empty() {
            let description = form_value(q, "error_description");
            let page = self.page(&t("授权未完成"), &description);
            return (page, Some(Err(AuthError::Denied { error, description })));
        }

        // 常数时间比较: state 是防 CSRF 的凭据, 按普通字符串比较会泄漏前缀信息。
        if !constant_time_eq(
            form_value(q, "state").as_bytes(),
            self.want_state.as_bytes(),
        ) {
            let page = self.page(&t("授权未完成"), &t("状态校验失败，请重试。"));
            return (page, Some(Err(AuthError::StateMismatch)));
        }

        let code = form_value(q, "code");
        if code.is_empty() {
            let page = self.page(&t("授权未完成"), &t("服务器未返回授权码。"));
            return (page, Some(Err(AuthError::NoCode)));
        }

        let page = self.page(&t("登录成功"), &t("可以关闭这个页面，回到 CZL Mail。"));
        (page, Some(Ok(code)))
    }

    /// 极简的结果页。样式内联, 因为这个页面由临时的回环服务器提供, 取不到应用自身的任何静态资源。
    fn page(&self, title: &str, detail: &str) -> Page {
        if let Some(to) = self.return_url.as_ref().filter(|u| !u.is_empty()) {
            return Page::Redirect(to.clone());
        }
        // detail 可能来自服务器回传的 error_description, 一律转义。
        let (title, detail) = (html_escape(title), html_escape(detail));
        Page::Html(format!(
            r#"<!doctype html><html><head><meta charset="utf-8">
<title>{title}</title></head>
<body style="margin:0;display:flex;align-items:center;justify-content:center;height:100vh;
background:#F6F7F8;color:#10131A;font:15px/1.6 system-ui,-apple-system,sans-serif">
<div style="text-align:center"><h1 style="font-size:18px;margin:0 0 8px">{title}</h1>
<p style="margin:0;color:#687280;font-size:14px">{detail}</p></div></body></html>"#
        ))
    }
}

/// 同 Go 的 `subtle.ConstantTimeCompare`: 长度不同直接不等, 长度相同时逐字节比较不提前退出。
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 32 字节随机数的 base64url (无填充), 用作 state 与 PKCE verifier。
fn random_string() -> AuthResult<String> {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(AuthError::Random)?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::auth::Metadata;

    fn config(token_endpoint: &str) -> Config {
        Config {
            metadata: Metadata {
                authorization_endpoint: "https://idp.example/authorize".into(),
                token_endpoint: token_endpoint.into(),
                ..Metadata::default()
            },
            client_id: "client".into(),
            redirect_uri: "http://127.0.0.1:47821/callback".into(),
            scopes: vec!["openid".into(), "urn:ietf:params:oauth:scope:mail".into()],
            text: None,
        }
    }

    fn callback(return_url: Option<&str>) -> Callback {
        let (out, _rx) = mpsc::channel(1);
        Callback {
            want_state: "s1".into(),
            return_url: return_url.map(str::to_owned),
            cfg: config("https://idp.example/token"),
            out,
        }
    }

    fn req(target: &str) -> Request {
        Request {
            target: target.into(),
            body: Vec::new(),
        }
    }

    #[test]
    fn auth_url_matches_x_oauth2() {
        let url = auth_code_url(&config(""), "st", "verifier");
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(b"verifier"));
        assert_eq!(
            url,
            format!(
                "https://idp.example/authorize?access_type=offline&client_id=client&code_challenge={challenge}&code_challenge_method=S256&redirect_uri=http%3A%2F%2F127.0.0.1%3A47821%2Fcallback&response_type=code&scope=openid+urn%3Aietf%3Aparams%3Aoauth%3Ascope%3Amail&state=st"
            )
        );
    }

    #[test]
    fn callback_results() {
        let cb = callback(None);
        assert_eq!(cb.handle(&req("/favicon.ico")).0, Page::NotFound);

        let (page, res) = cb.handle(&req("/callback?code=c1&state=s1"));
        assert!(matches!(res, Some(Ok(ref c)) if c == "c1"));
        assert!(matches!(page, Page::Html(ref h) if h.contains("登录成功")));

        let (_, res) = cb.handle(&req("/callback?code=c1&state=s2"));
        assert!(matches!(res, Some(Err(AuthError::StateMismatch))));

        let (_, res) = cb.handle(&req("/callback?state=s1"));
        assert!(matches!(res, Some(Err(AuthError::NoCode))));

        let (page, res) = cb.handle(&req(
            "/callback?error=access_denied&error_description=%3Cscript%3E",
        ));
        assert!(matches!(res, Some(Err(ref e)) if e.code() == 3023));
        assert!(
            matches!(page, Page::Html(ref h) if h.contains("&lt;script&gt;") && !h.contains("<script>"))
        );
    }

    #[test]
    fn callback_redirects_to_return_url() {
        let cb = callback(Some("czlmail://oauth"));
        let (page, _) = cb.handle(&req("/callback?code=c1&state=s1"));
        assert_eq!(page, Page::Redirect("czlmail://oauth".into()));
    }

    #[test]
    fn random_strings_differ() {
        let a = random_string().unwrap_or_default();
        let b = random_string().unwrap_or_default();
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
    }

    /// 记下授权地址, 不打开任何东西。
    #[derive(Default)]
    struct FakeBrowser {
        opened: Mutex<Option<String>>,
        closed: Mutex<bool>,
    }

    impl Browser for FakeBrowser {
        fn open(&self, url: &str) -> std::io::Result<()> {
            if let Ok(mut o) = self.opened.lock() {
                *o = Some(url.to_owned());
            }
            Ok(())
        }
        fn close(&self) {
            if let Ok(mut c) = self.closed.lock() {
                *c = true;
            }
        }
    }

    async fn get(addr: std::net::SocketAddr, target: &str) -> String {
        let Ok(mut s) = TcpStream::connect(addr).await else {
            return String::new();
        };
        let _ = s
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .await;
        let mut out = String::new();
        let _ = s.read_to_string(&mut out).await;
        out
    }

    #[tokio::test]
    async fn authorize_end_to_end() {
        // 假令牌端点: 收到授权码就发令牌。
        let token_srv = crate::auth::tests::spawn_server(|req| {
            let body = String::from_utf8_lossy(&req.body).into_owned();
            if form_value(&body, "code") == "c1"
                && form_value(&body, "grant_type") == "authorization_code"
                && !form_value(&body, "code_verifier").is_empty()
                && form_value(&body, "client_id") == "client"
            {
                (200, r#"{"access_token":"a1","token_type":"bearer","refresh_token":"r1","expires_in":3600}"#)
            } else {
                (400, r#"{"error":"invalid_grant"}"#)
            }
        })
        .await;

        let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)).await else {
            panic!("bind");
        };
        let Ok(addr) = listener.local_addr() else {
            panic!("addr");
        };
        let cfg = config(&format!("http://{}/token", token_srv.addr));
        let browser = FakeBrowser::default();

        let flow = authorize(&cfg, listener, &browser, std::future::pending());
        let user = async {
            // 等授权页被"打开", 取出 state 后模拟浏览器回调。
            loop {
                let opened = browser.opened.lock().ok().and_then(|o| o.clone());
                if let Some(url) = opened {
                    let query = url
                        .split_once('?')
                        .map(|(_, q)| q.to_owned())
                        .unwrap_or_default();
                    let state = form_value(&query, "state");
                    let resp = get(addr, &format!("/callback?code=c1&state={state}")).await;
                    assert!(resp.starts_with("HTTP/1.1 200"));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (tok, ()) = tokio::join!(flow, user);
        let tok = tok.unwrap_or_default();
        assert_eq!(tok.access_token, "a1");
        assert_eq!(tok.refresh_token, "r1");
        assert!(browser.closed.lock().map(|c| *c).unwrap_or(false));
    }

    #[tokio::test]
    async fn authorize_cancelled_is_3021() {
        let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)).await else {
            panic!("bind");
        };
        let browser = FakeBrowser::default();
        let res = authorize(&config(""), listener, &browser, async {}).await;
        assert!(matches!(res, Err(ref e) if e.code() == 3021));
    }
}
