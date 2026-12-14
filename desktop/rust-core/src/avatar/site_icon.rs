//! 直连发件方网站取图标, 作为聚合图标服务查不到时的兜底。
//!
//! 聚合服务对国内站点、小众域名覆盖很差(京东、顺丰都查不到), 而这些站点的首页
//! 几乎都声明了图标。代价是向发件方的网站发一次请求, 但它与"哪封邮件被打开"无关:
//! 同一域名 14 天只取一次, 且在列表渲染时统一发生。

use std::{
    cell::{Cell, RefCell},
    sync::LazyLock,
};

use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        BufferQueue, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer,
        TokenizerOpts, states::RawKind,
    },
};
use reqwest::{
    Method, Request, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, HeaderValue, USER_AGENT},
};
use url::Url;

use super::{
    cache::CachedAvatar,
    upstream::{MAX_IMAGE_BYTES, Upstream, header_str},
};
use crate::{
    imgcache,
    safehttp::{self, SafeHttpError},
};

const MAX_PAGE_BYTES: usize = 512 << 10;

/// 用常见浏览器标识: 不少站点对非浏览器 UA 直接返回 403 或验证页。
static USER_AGENT_VALUE: LazyLock<String> = LazyLock::new(|| safehttp::browser_user_agent(""));

impl Upstream {
    /// 依次尝试 `https://domain/` 与 `https://www.domain/`:
    /// 解析首页声明的图标, 没有声明时取 /favicon.ico。
    ///
    /// 返回值语义同 `fetch`: 为 `None` 表示网络层面失败, 不应写负缓存。
    pub(super) async fn fetch_site_icon(&self, domain: &str) -> Option<CachedAvatar> {
        let mut reachable = false;
        for host in [domain.to_owned(), format!("www.{domain}")] {
            let (img, ok) = self.icon_from_host(&host).await;
            if img.is_some() {
                return img;
            }
            reachable = reachable || ok;
        }
        if !reachable {
            return None;
        }
        Some(CachedAvatar::missing())
    }

    /// 返回找到的图标; 第二项表示该主机至少能连上。
    async fn icon_from_host(&self, host: &str) -> (Option<CachedAvatar>, bool) {
        let Ok((page, base)) = self.get_page(&format!("https://{host}/")).await else {
            return (None, false);
        };

        for href in icon_links(&page) {
            let Ok(u) = base.join(&href) else {
                continue;
            };
            if u.scheme() != "https" && u.scheme() != "http" {
                continue;
            }
            if let Some(img) = self.get_icon(u).await {
                return (Some(img), true);
            }
        }

        match base.join("/favicon.ico") {
            Ok(fallback) => (self.get_icon(fallback).await, true),
            Err(_) => (None, true),
        }
    }

    /// 取首页 HTML, 返回内容与重定向之后的最终地址 (相对图标路径以它为基准)。
    async fn get_page(&self, target: &str) -> Result<(Vec<u8>, Url), PageError> {
        let url = Url::parse(target).map_err(|_| PageError)?;
        let req = request(url, "text/html");
        let mut resp = self.site.execute(req).await.map_err(PageError::from)?;

        // 非 200 的页面也可能带图标声明 (比如需要登录的 403 页), 照样解析。
        let (mut data, err) = safehttp::read_limited(&mut resp, MAX_PAGE_BYTES).await;
        if err.is_some() && data.is_empty() {
            return Err(PageError);
        }
        if !header_str(&resp, CONTENT_TYPE)
            .to_lowercase()
            .contains("html")
        {
            data.clear();
        }
        Ok((data, resp.url().clone()))
    }

    async fn get_icon(&self, target: Url) -> Option<CachedAvatar> {
        let req = request(target, "image/*");
        let mut resp = self.site.execute(req).await.ok()?;
        if resp.status() != StatusCode::OK {
            return None;
        }

        let (data, err) = safehttp::read_limited(&mut resp, MAX_IMAGE_BYTES + 1).await;
        if err.is_some() || data.len() > MAX_IMAGE_BYTES || data.len() < 64 {
            return None;
        }
        let ct = image_type(&data, &header_str(&resp, CONTENT_TYPE))?;
        Some(CachedAvatar::image(ct, data))
    }
}

/// 首页取不到 (连不上、被拦、读不出内容)。原因不需要区分, 调用方只看能不能连上。
#[derive(Debug)]
struct PageError;

impl From<SafeHttpError> for PageError {
    fn from(err: SafeHttpError) -> Self {
        tracing::debug!(error = %err, "fetch site page");
        Self
    }
}

fn request(url: Url, accept: &'static str) -> Request {
    let mut req = Request::new(Method::GET, url);
    let headers = req.headers_mut();
    headers.insert(ACCEPT, HeaderValue::from_static(accept));
    if let Ok(ua) = HeaderValue::from_str(&USER_AGENT_VALUE) {
        headers.insert(USER_AGENT, ua);
    }
    req
}

/// 按内容判定图片类型, 不信任服务器声明: 很多站点把 favicon.ico 标成
/// text/plain 或 application/octet-stream, 而软 404 页面又会被标成 image/x-icon。
///
/// 与 `imgcache::image_type` 的区别: 不认 AVIF (与 Go 版相同)。
fn image_type(data: &[u8], declared: &str) -> Option<&'static str> {
    if let Some(sniffed) = imgcache::sniff_bitmap(data) {
        return Some(sniffed);
    }
    // SVG 嗅探出来是文本类型, 只在服务器也声明为 SVG 时接受。
    // 头像响应带 CSP sandbox, 即使被直接打开也不会执行其中的脚本。
    imgcache::declared_svg(data, declared).then_some("image/svg+xml")
}

/// 从 HTML 里取图标声明, 按清晰度排序: apple-touch-icon 通常是
/// 180px 的 PNG, 缩到头像尺寸比 16px 的 favicon 清楚得多。
fn icon_links(page: &[u8]) -> Vec<String> {
    if page.is_empty() {
        return Vec::new();
    }

    let sink = LinkSink::default();
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(&String::from_utf8_lossy(page)));
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let links = tokenizer.sink.links.into_inner();

    let mut out = Vec::with_capacity(links.len());
    for rank in (1..=3).rev() {
        out.extend(
            links
                .iter()
                .filter(|(_, r)| *r == rank)
                .map(|(href, _)| href.clone()),
        );
    }
    out
}

/// 逐个标签收集 `<link>` 图标声明, 到 `<body>` 为止 (同 Go 版按 token 扫描, 不建 DOM)。
#[derive(Default)]
struct LinkSink {
    links: RefCell<Vec<(String, u8)>>,
    done: Cell<bool>,
}

impl TokenSink for LinkSink {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let TagToken(tag) = token else {
            return TokenSinkResult::Continue;
        };
        if tag.kind != StartTag || self.done.get() {
            return TokenSinkResult::Continue;
        }
        let name: &str = &tag.name;
        match name {
            "body" => {
                self.done.set(true);
                TokenSinkResult::Continue
            }
            "link" => {
                self.link(&tag);
                TokenSinkResult::Continue
            }
            // 单独用分词器时由调用方切换原始文本状态 (Go 的分词器自己做): 否则脚本里的
            // "<link" 字样会被当成标签。
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "iframe" | "noembed" | "noframes" | "noscript" | "xmp" => {
                TokenSinkResult::RawData(RawKind::Rawtext)
            }
            "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
            "plaintext" => TokenSinkResult::Plaintext,
            _ => TokenSinkResult::Continue,
        }
    }
}

impl LinkSink {
    fn link(&self, tag: &Tag) {
        let mut rel = String::new();
        let mut href = String::new();
        let mut sizes = String::new();
        for attr in &tag.attrs {
            let key: &str = &attr.name.local;
            match key {
                "rel" => rel = attr.value.to_lowercase(),
                "href" => attr.value.trim().clone_into(&mut href),
                "sizes" => attr.value.to_string().clone_into(&mut sizes),
                _ => {}
            }
        }
        if href.is_empty() || href.starts_with("data:") {
            return;
        }

        let fields: Vec<&str> = rel.split_whitespace().collect();
        let rank = if fields.contains(&"apple-touch-icon")
            || fields.contains(&"apple-touch-icon-precomposed")
        {
            3
        } else if fields.contains(&"icon") {
            if icon_size(&sizes) >= 64 { 2 } else { 1 }
        } else {
            return;
        };
        self.links.borrow_mut().push((href, rank));
    }
}

fn icon_size(sizes: &str) -> i64 {
    sizes
        .to_lowercase()
        .split_whitespace()
        .filter_map(|s| s.split('x').next().and_then(|w| w.parse::<i64>().ok()))
        .fold(0, i64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_icon_links() {
        let page = r#"<html><head>
<link rel="stylesheet" href="/a.css">
<link rel="shortcut icon" href="/favicon.ico">
<link rel="icon" sizes="192x192" href="/big.png">
<link rel="apple-touch-icon" href="https://cdn.example.com/touch.png">
</head><body><link rel="icon" href="/ignored.png"></body></html>"#;
        let got = icon_links(page.as_bytes());
        let want = vec![
            "https://cdn.example.com/touch.png",
            "/big.png",
            "/favicon.ico",
        ];
        assert_eq!(got, want);
    }

    /// 不在 Go 用例里: 脚本与注释里的 "<link" 字样不算声明。
    #[test]
    fn test_icon_links_skips_raw_text() {
        let page = r#"<head><script>var s = '<link rel="icon" href="/js.png">';</script>
<!-- <link rel="icon" href="/comment.png"> -->
<link rel="ICON" href=" /real.png "></head>"#;
        assert_eq!(icon_links(page.as_bytes()), vec!["/real.png"]);
    }

    #[test]
    fn test_image_type() {
        let mut ico = vec![0u8, 0, 1, 0, 1, 0];
        ico.extend([0u8; 80]);
        assert_eq!(
            image_type(&ico, "text/plain"),
            Some("image/x-icon"),
            "ico sniff"
        );
        assert_eq!(
            image_type(b"<!doctype html><html>not found</html>", "image/x-icon"),
            None,
            "soft 404 accepted"
        );
        assert_eq!(
            image_type(
                br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
                "image/svg+xml"
            ),
            Some("image/svg+xml")
        );
    }
}
