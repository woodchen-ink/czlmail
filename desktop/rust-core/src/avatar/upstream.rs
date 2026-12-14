use std::time::Duration;

use reqwest::{Method, Request, StatusCode, header::CONTENT_TYPE};
use url::Url;

use super::cache::CachedAvatar;
use crate::safehttp::{self, SafeHttpError};

const GRAVATAR_BASE: &str = "https://i.czl.net/avatar/";
const FAVICON_BASE: &str = "https://icons.duckduckgo.com/ip3/";
/// BIMI 徽标接口, 见 `bimi.rs`。
const BIMI_BASE: &str = "https://i.czl.net/bimi/";

pub(super) const MAX_IMAGE_BYTES: usize = 512 << 10;

/// 构造头像服务失败 (HTTP 客户端初始化不了)。Go 版构造不会失败, 没有对应的错误码。
#[derive(Debug, thiserror::Error)]
pub enum AvatarError {
    #[error("build avatar http client failed")]
    Client(#[source] reqwest::Error),
    #[error("build avatar http client failed")]
    SiteClient(#[source] SafeHttpError),
}

/// 头像的各个上游。
pub(super) struct Upstream {
    pub(super) client: reqwest::Client,
    /// 直连发件方网站, 带内网地址拦截。
    pub(super) site: safehttp::Client,
    pub(super) gravatar_base: String,
    pub(super) favicon_base: String,
    pub(super) bimi_base: String,
}

impl Upstream {
    pub(super) fn new() -> Result<Self, AvatarError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(AvatarError::Client)?;
        let site =
            safehttp::Client::new(Duration::from_secs(12)).map_err(AvatarError::SiteClient)?;
        Ok(Self {
            client,
            site,
            gravatar_base: GRAVATAR_BASE.to_owned(),
            favicon_base: FAVICON_BASE.to_owned(),
            bimi_base: BIMI_BASE.to_owned(),
        })
    }

    /// 拉取上游。返回 `None` 表示请求本身失败 (不应缓存),
    /// `Some` 时要么是图片、要么是确认不存在。
    pub(super) async fn fetch(&self, key: &str) -> Option<CachedAvatar> {
        let target = if let Some(domain) = key.strip_prefix("b:") {
            return self.fetch_bimi(domain).await;
        } else if let Some(domain) = key.strip_prefix("s:") {
            // 界面滚走取消了请求也把这一次抓完: 拉取在独立的任务里跑 (见 service.rs 的 join),
            // 合并在 inflight 上的其它请求还在等结果。
            return self.fetch_site_icon(domain).await;
        } else if let Some(hash) = key.strip_prefix("g:") {
            // d=404 让没有头像的地址返回 404, 而不是一张默认占位图 ——
            // 默认图会盖掉后面更有信息量的域名图标。
            format!("{}{hash}?s=96&d=404", self.gravatar_base)
        } else {
            let domain = key.strip_prefix("f:")?;
            format!("{}{}.ico", self.favicon_base, path_escape(domain))
        };

        let url = Url::parse(&target).ok()?;
        let mut resp = self
            .client
            .execute(Request::new(Method::GET, url))
            .await
            .ok()?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Some(CachedAvatar::missing());
        }
        if resp.status() != StatusCode::OK {
            return None;
        }

        let (data, err) = safehttp::read_limited(&mut resp, MAX_IMAGE_BYTES + 1).await;
        if err.is_some() || data.len() > MAX_IMAGE_BYTES {
            return None;
        }

        let ct = header_str(&resp, CONTENT_TYPE);
        if !ct.starts_with("image/") {
            // 上游返回 HTML 错误页之类的内容时不当图片缓存, 也不交给 <img>。
            return Some(CachedAvatar::missing());
        }
        // 只有一两个像素的图标是上游的"没有图标"占位, 按不存在处理。
        if data.len() < 100 {
            return Some(CachedAvatar::missing());
        }
        Some(CachedAvatar::image(ct, data))
    }
}

/// 响应头的文本值; 没有或不是可见 ASCII 时为空串 (同 Go 的 Header.Get)。
pub(super) fn header_str(resp: &reqwest::Response, name: reqwest::header::HeaderName) -> String {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

/// 同 Go 的 `url.PathEscape`: 只保留路径段里不需转义的字符。
pub(super) fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+,:;=@".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_path_escape() {
        assert_eq!(path_escape("example.co.uk"), "example.co.uk");
        assert_eq!(path_escape("a/b c?"), "a%2Fb%20c%3F");
    }
}
