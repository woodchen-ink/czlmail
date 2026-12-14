use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use reqwest::{
    dns::{Addrs, Name, Resolve, Resolving},
    header::LOCATION,
    redirect,
};
use url::{Host, Url};

const MAX_REDIRECTS: usize = 5;

/// 判断目标地址能不能连。正式代码只用 [`public_ip`]; 测试经 `Client::with_check`
/// 放行本机测试服务器的地址。
type Check = fn(IpAddr) -> bool;

/// 目标解析到了内网或本机地址。放进 reqwest 错误链里, 由 [`classify`] 认出来。
#[derive(Debug, thiserror::Error)]
#[error("blocked non-public address")]
struct BlockedAddress;

#[derive(Debug, thiserror::Error)]
#[error("unsupported redirect scheme {0:?}")]
struct UnsupportedScheme(String);

#[derive(Debug, thiserror::Error)]
pub enum SafeHttpError {
    /// 目标 (含跳转之后的) 是内网、本机等非公网地址。
    #[error("blocked non-public address")]
    Blocked,
    #[error("build http client failed")]
    Build(#[source] reqwest::Error),
    #[error("request failed")]
    Request(#[source] reqwest::Error),
    /// 跳转到 http/https 以外的地址 (如 `file:`)。
    #[error("unsupported redirect scheme")]
    UnsupportedRedirect,
}

/// 直连客户端。地址完全由发件人控制, 可以解析到 127.0.0.1 或局域网设备,
/// 因此按实际连接的 IP 拒绝非公网地址 —— 在请求前解析一次再检查挡不住 DNS rebinding,
/// 重定向也会绕过只针对首个 URL 的检查。
///
/// Go 版在拨号 (`net.Dialer.Control`) 时检查。reqwest 没有拨号钩子, 这里分两处做,
/// 覆盖全部连接路径:
/// - 主机名经自定义解析器 [`PublicResolver`]: 连接器只连解析器给出的地址,
///   每次建连都重新解析、重新检查, 所以检查的就是实际连接的 IP;
/// - IP 字面量 (连接器不经解析器直接连) 在发请求前与每一跳重定向时检查。
///
/// 不走代理: 经代理时实际连接的是代理, 目标地址无从检查 (Go 版对本机代理同样连不上)。
#[derive(Clone)]
pub struct Client {
    inner: reqwest::Client,
    check: Check,
}

impl Client {
    pub fn new(timeout: Duration) -> Result<Self, SafeHttpError> {
        Self::build(timeout, public_ip)
    }

    /// 测试专用: 换掉地址检查, 让本机测试服务器能连上。
    #[cfg(test)]
    pub(crate) fn with_check(timeout: Duration, check: Check) -> Result<Self, SafeHttpError> {
        Self::build(timeout, check)
    }

    fn build(timeout: Duration, check: Check) -> Result<Self, SafeHttpError> {
        let policy = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                // 同 Go 的 http.ErrUseLastResponse: 不再跟随, 返回最后一个响应。
                return attempt.stop();
            }
            let scheme = attempt.url().scheme();
            if scheme != "https" && scheme != "http" {
                let scheme = scheme.to_owned();
                return attempt.error(UnsupportedScheme(scheme));
            }
            if !url_allowed(attempt.url(), check) {
                return attempt.error(BlockedAddress);
            }
            attempt.follow()
        });
        let inner = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(5))
            // Go 版 ResponseHeaderTimeout 6 秒; reqwest 没有单独的响应头超时, 按每次读的超时算。
            .read_timeout(Duration::from_secs(6))
            .pool_max_idle_per_host(2)
            .no_proxy()
            .redirect(policy)
            .dns_resolver(Arc::new(PublicResolver { check }))
            .build()
            .map_err(SafeHttpError::Build)?;
        Ok(Self { inner, check })
    }

    /// 发请求。目标或任一跳重定向落到非公网地址时返回 [`SafeHttpError::Blocked`]。
    pub async fn execute(
        &self,
        request: reqwest::Request,
    ) -> Result<reqwest::Response, SafeHttpError> {
        if !url_allowed(request.url(), self.check) {
            return Err(SafeHttpError::Blocked);
        }
        let resp = self.inner.execute(request).await.map_err(classify)?;
        // `file:` 这类地址表示不成 http::Uri, reqwest 不会把它交给跳转策略, 而是直接返回 3xx。
        // Go 版在 CheckRedirect 里报错, 这里补上同样的判断。
        if resp.status().is_redirection()
            && let Some(location) = resp.headers().get(LOCATION)
            && let Ok(next) = resp.url().join(location.to_str().unwrap_or_default())
            && next.scheme() != "https"
            && next.scheme() != "http"
        {
            return Err(SafeHttpError::UnsupportedRedirect);
        }
        Ok(resp)
    }
}

/// 把错误链里的 [`BlockedAddress`] 认成 [`SafeHttpError::Blocked`]。
fn classify(err: reqwest::Error) -> SafeHttpError {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&err);
    while let Some(cur) = source {
        if cur.is::<BlockedAddress>() {
            return SafeHttpError::Blocked;
        }
        source = cur.source();
    }
    SafeHttpError::Request(err)
}

/// IP 字面量的主机直接检查; 主机名交给解析器在建连时检查。
fn url_allowed(url: &Url, check: Check) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => check(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => check(IpAddr::V6(ip)),
        // http/https 的 URL 解析已把 IPv4 写法规范成 Ipv4; 这里再挡一次能被当成 IP 的主机名,
        // 连接器遇到这种字符串会跳过解析器直接连。
        Some(Host::Domain(name)) => name
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .map_or(true, check),
        None => false,
    }
}

/// 解析主机名, 只留检查通过的地址。全被拒时报 [`BlockedAddress`]。
struct PublicResolver {
    check: Check,
}

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let check = self.check;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let kept = filter_addrs(addrs, check)?;
            Ok(Box::new(kept.into_iter()) as Addrs)
        })
    }
}

/// 一个域名可以同时解析出公网与内网地址: 只连公网的那些 (Go 版逐个拨号时内网的被拒、
/// 接着试下一个, 结果相同)。
fn filter_addrs(
    addrs: impl IntoIterator<Item = SocketAddr>,
    check: Check,
) -> Result<Vec<SocketAddr>, BlockedAddress> {
    let kept: Vec<SocketAddr> = addrs.into_iter().filter(|a| check(a.ip())).collect();
    if kept.is_empty() {
        return Err(BlockedAddress);
    }
    Ok(kept)
}

/// 判断是否公网地址。规则同 Go 的 `safehttp.PublicIP`: 排除回环、私有、未指定、
/// 链路本地 (单播与组播)、组播、接口本地组播。IPv4 映射的 IPv6 (`::ffff:127.0.0.1`)
/// 按其中的 IPv4 判断 (Go 的 net.IP 同样如此)。
pub fn public_ip(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast())
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            let unique_local = first & 0xfe00 == 0xfc00;
            let link_local = first & 0xffc0 == 0xfe80;
            // 组播 ff00::/8 已包含链路本地组播与接口本地组播。
            !(v6.is_loopback()
                || unique_local
                || v6.is_unspecified()
                || link_local
                || v6.is_multicast())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;

    use super::*;
    use crate::safehttp::test_server::{Reply, TestServer};

    #[test]
    fn test_public_ip() {
        for (addr, want) in [
            ("127.0.0.1", false),
            ("10.1.2.3", false),
            ("192.168.1.1", false),
            ("169.254.1.1", false),
            ("::1", false),
            ("fd00::1", false),
            ("0.0.0.0", false),
            ("1.1.1.1", true),
            ("2606:4700::1111", true),
            // 以下不在 Go 用例里: IPv4 映射的 IPv6、链路本地与组播。
            ("::ffff:127.0.0.1", false),
            ("::ffff:10.0.0.1", false),
            ("::ffff:1.1.1.1", true),
            ("fe80::1", false),
            ("ff02::1", false),
            ("ff01::1", false),
            ("224.0.0.1", false),
            ("::", false),
        ] {
            let ip: IpAddr = addr.parse().unwrap();
            assert_eq!(public_ip(ip), want, "public_ip({addr})");
        }
    }

    #[test]
    fn test_filter_addrs() {
        let mixed: Vec<SocketAddr> = vec![
            "10.0.0.1:0".parse().unwrap(),
            "1.2.3.4:0".parse().unwrap(),
            "[::ffff:127.0.0.1]:0".parse().unwrap(),
        ];
        let kept = filter_addrs(mixed, public_ip).unwrap();
        assert_eq!(kept, vec!["1.2.3.4:0".parse::<SocketAddr>().unwrap()]);

        let private: Vec<SocketAddr> = vec![
            "127.0.0.1:0".parse().unwrap(),
            "[fd00::1]:0".parse().unwrap(),
        ];
        assert!(filter_addrs(private, public_ip).is_err());
    }

    fn get(url: &str) -> reqwest::Request {
        reqwest::Request::new(reqwest::Method::GET, url.parse().unwrap())
    }

    /// 测试客户端只放行 IPv6 回环 (测试服务器 A 所在), 其余照正式规则; 被测的 127.0.0.1
    /// 服务器 B 只有被连上才会计数。
    fn only_v6_loopback(ip: IpAddr) -> bool {
        ip == IpAddr::V6(Ipv6Addr::LOCALHOST) || public_ip(ip)
    }

    async fn victim() -> TestServer {
        TestServer::start("127.0.0.1:0", |_| Reply::new(200, "secret")).await
    }

    #[tokio::test]
    async fn test_literal_loopback_blocked() {
        let b = victim().await;
        let client = Client::new(Duration::from_secs(5)).unwrap();
        for url in [
            b.url(),
            format!("http://[::ffff:127.0.0.1]:{}/", b.addr.port()),
            format!("http://2130706433:{}/", b.addr.port()),
        ] {
            let err = client.execute(get(&url)).await.unwrap_err();
            assert!(matches!(err, SafeHttpError::Blocked), "{url}: {err:?}");
        }
        assert_eq!(b.hits(), 0);
    }

    /// 域名解析到内网地址: localhost 解析出 127.0.0.1 / ::1, 在建连时被拒。
    #[tokio::test]
    async fn test_domain_resolving_to_loopback_blocked() {
        let b = victim().await;
        let client = Client::new(Duration::from_secs(5)).unwrap();
        let url = format!("http://localhost:{}/", b.addr.port());
        let err = client.execute(get(&url)).await.unwrap_err();
        assert!(matches!(err, SafeHttpError::Blocked), "{err:?}");
        assert_eq!(b.hits(), 0);
    }

    /// 首个地址放行, 重定向到 127.0.0.1 (含 IPv4 映射的 IPv6 写法与域名) 时被拒。
    #[tokio::test]
    async fn test_redirect_to_loopback_blocked() {
        let b = victim().await;
        let port = b.addr.port();
        let a = TestServer::start("[::1]:0", move |path| match path {
            "/ok" => Reply::new(200, "hello"),
            "/to-v4" => Reply::redirect(&format!("http://127.0.0.1:{port}/")),
            "/to-mapped" => Reply::redirect(&format!("http://[::ffff:127.0.0.1]:{port}/")),
            "/to-private" => Reply::redirect(&format!("http://10.0.0.1:{port}/")),
            "/to-file" => Reply::redirect("file:///etc/passwd"),
            _ => Reply::new(404, ""),
        })
        .await;
        let client = Client::with_check(Duration::from_secs(5), only_v6_loopback).unwrap();

        // 对照: 放行的地址能正常取到。
        let mut resp = client
            .execute(get(&format!("{}/ok", a.url())))
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let (body, err) = crate::safehttp::read_limited(&mut resp, 1024).await;
        assert!(err.is_none());
        assert_eq!(body, b"hello");

        for path in ["/to-v4", "/to-mapped", "/to-private"] {
            let err = client
                .execute(get(&format!("{}{path}", a.url())))
                .await
                .unwrap_err();
            assert!(matches!(err, SafeHttpError::Blocked), "{path}: {err:?}");
        }
        let err = client
            .execute(get(&format!("{}/to-file", a.url())))
            .await
            .unwrap_err();
        assert!(matches!(err, SafeHttpError::UnsupportedRedirect), "{err:?}");
        assert_eq!(b.hits(), 0);

        // 正式规则下连 IPv6 回环本身也被拒。
        let strict = Client::new(Duration::from_secs(5)).unwrap();
        let err = strict
            .execute(get(&format!("{}/ok", a.url())))
            .await
            .unwrap_err();
        assert!(matches!(err, SafeHttpError::Blocked), "{err:?}");
    }

    /// 最多跟随 4 次跳转: 第 5 次不再跟随, 返回最后一个 3xx 响应 (同 Go)。
    #[tokio::test]
    async fn test_redirect_limit() {
        let a = TestServer::start("[::1]:0", |path| {
            let n: u32 = path
                .trim_start_matches("/loop/")
                .parse()
                .unwrap_or_default();
            Reply::redirect(&format!("/loop/{}", n + 1))
        })
        .await;
        let client = Client::with_check(Duration::from_secs(5), only_v6_loopback).unwrap();
        let resp = client
            .execute(get(&format!("{}/loop/0", a.url())))
            .await
            .unwrap();
        assert_eq!(resp.status(), 302);
        assert_eq!(resp.url().path(), "/loop/4");
        assert_eq!(a.hits(), 5);
    }
}
