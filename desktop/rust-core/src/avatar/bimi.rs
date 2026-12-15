//! BIMI 徽标由 i.czl.net 的 /bimi/<发件域> 提供: 它查 default._bimi 记录 (没有时退到可注册域),
//! 要求发件域 DMARC 是 reject / quarantine 且作用于全部邮件 (不是 t=y 测试模式), 取回 SVG 并校验后返回。
//! 头像按地址缓存, 与具体某封邮件无关, 没法逐封核对 DMARC 结果, 所以只按域名策略把关;
//! 冒用这类域名的邮件会被收件服务器拒收或进垃圾邮件。VMC 证书 (a=) 不校验。
//!
//! 经 i.czl.net 而不是本机直连: 徽标地址由发件方指定, 本机直连等于告诉对方"有客户端在看你的邮件";
//! 走 i.czl.net 后与 Gravatar 一样不触达发件方, 新邮件到达时也能预热。

use quick_xml::events::Event;
use reqwest::{
    Method, Request, StatusCode,
    header::{ACCEPT, HeaderValue},
};
use url::Url;

use super::{
    cache::CachedAvatar,
    upstream::{MAX_IMAGE_BYTES, Upstream, path_escape},
};
use crate::safehttp;

impl Upstream {
    /// 取发件域的徽标。接口约定: 200 为 SVG, 404 为确认没有 (无记录、策略不够严、
    /// 徽标不合规), 其它状态是暂时失败。返回值语义同 `fetch`: 为 `None` 时不写负缓存。
    pub(super) async fn fetch_bimi(&self, domain: &str) -> Option<CachedAvatar> {
        let url = Url::parse(&format!("{}{}", self.bimi_base, path_escape(domain))).ok()?;
        let mut req = Request::new(Method::GET, url);
        req.headers_mut()
            .insert(ACCEPT, HeaderValue::from_static("image/svg+xml"));
        let mut resp = self.client.execute(req).await.ok()?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Some(CachedAvatar::missing());
        }
        if resp.status() != StatusCode::OK {
            return None;
        }
        let (data, err) = safehttp::read_limited(&mut resp, MAX_IMAGE_BYTES + 1).await;
        if err.is_some() {
            return None;
        }
        // 服务端已校验过; 这里再挡一次, 不让一个出错的上游把带脚本的 SVG 存进本机缓存。
        if data.len() > MAX_IMAGE_BYTES || !is_bimi_svg(&data) {
            return Some(CachedAvatar::missing());
        }
        Some(CachedAvatar::image("image/svg+xml", data))
    }
}

/// 只认根元素是 `<svg>` 且不含脚本的文档 (BIMI 的 SVG Tiny PS 不允许脚本)。
/// 界面以 `<img>` 显示头像, 其中的 SVG 本就不执行脚本, 响应另带 CSP sandbox。
pub(super) fn is_bimi_svg(data: &[u8]) -> bool {
    let lower = data.to_ascii_lowercase();
    if contains(&lower, b"<script") || contains(&lower, b"<foreignobject") {
        return false;
    }
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(el) | Event::Empty(el)) => {
                return el.local_name().as_ref() == "svg";
            }
            Ok(Event::Eof) | Err(_) => return false,
            Ok(_) => buf.clear(),
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        avatar::service::rounds,
        safehttp::test_server::{Reply, TestServer},
    };

    const TEST_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" version="1.2" baseProfile="tiny-ps"><title>X</title></svg>"#;

    #[tokio::test]
    async fn test_fetch_bimi() {
        let srv = TestServer::start("127.0.0.1:0", |path| match path {
            "/bimi/shop.cn" => Reply::new(200, TEST_SVG).header("Content-Type", "image/svg+xml"),
            "/bimi/evil.cn" => Reply::new(200, "<svg><script>alert(1)</script></svg>"),
            "/bimi/down.cn" => Reply::new(502, ""),
            _ => Reply::new(404, "404 page not found"),
        })
        .await;
        let mut up = Upstream::new().unwrap();
        up.bimi_base = format!("{}/bimi/", srv.url());

        for (domain, ok, has_svg) in [
            ("shop.cn", true, true),
            ("none.cn", true, false),  // 404: 确认没有, 写负缓存
            ("evil.cn", true, false),  // 带脚本: 不收
            ("down.cn", false, false), // 上游出错: 不写负缓存
        ] {
            let img = up.fetch_bimi(domain).await;
            assert_eq!(img.is_some(), ok, "{domain}: ok");
            let got = img.as_ref().is_some_and(|i| !i.missing);
            assert_eq!(got, has_svg, "{domain}: image");
            if let Some(img) = img.filter(|i| !i.missing) {
                assert_eq!(img.content_type, "image/svg+xml", "{domain}: type");
            }
        }
    }

    #[test]
    fn test_is_bimi_svg() {
        for (data, want) in [
            (format!(r#"<?xml version="1.0"?>{TEST_SVG}"#), true),
            (format!("<!-- logo -->{TEST_SVG}"), true),
            (
                r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#
                    .to_owned(),
                false,
            ),
            (
                "<svg><foreignObject><div/></foreignObject></svg>".to_owned(),
                false,
            ),
            ("<html><body><svg></svg></body></html>".to_owned(), false),
            ("not xml at all".to_owned(), false),
        ] {
            assert_eq!(is_bimi_svg(data.as_bytes()), want, "{data:?}");
        }
    }

    #[test]
    fn test_warm_includes_bimi() {
        let (first, rest) = rounds("noreply@mail.shop.cn");
        assert!(
            first.get(1).is_some_and(|k| k.starts_with("b:")),
            "BIMI should be in the first round: {first:?}"
        );
        for key in &rest {
            assert!(
                key.starts_with("s:"),
                "only direct site icons belong to the second round: {rest:?}"
            );
        }
    }
}
