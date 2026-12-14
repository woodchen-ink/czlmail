//! 正文图片缓存 (Go `api_image_cache.go`): 远程图片经本地路径代理下载并落盘, 内嵌 (cid) 图片的预览也存一份,
//! 再次打开邮件时不必重新下载。容量 500MB, 按最近使用淘汰, 设置里可清除。

use std::{sync::Arc, time::Duration};

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderValue, USER_AGENT};
use serde_json::Value;
use url::Url;

use super::{App, LocalMethod, args::reply, attachment::MAX_PREVIEW_BYTES, attachment_local};
use crate::{
    AppError, AppResult,
    imgcache::{self, Cache},
    safehttp::{self, Client},
};

/// 单张远程图片的大小上限。
const MAX_REMOTE_IMAGE_BYTES: usize = 15 << 20;

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetImageCacheSize" => |a, _| reply(a.images().cache.as_ref().map_or(0, Cache::size)),
        "ClearImageCache" => |a, _| {
            if let Some(cache) = &a.images().cache {
                cache.clear().map_err(|err| {
                    tracing::warn!(%err, "clear image cache");
                    AppError::new(2240, "clear image cache")
                })?;
            }
            Ok(Value::Null)
        },
        _ => return None,
    })
}

/// 图片缓存与下载远程图片的客户端。定位不到缓存目录时没有缓存, 照常下载只是不缓存。
pub(crate) struct Images {
    pub(super) cache: Option<Cache>,
    pub(super) client: Option<Client>,
}

/// 下载远程图片用的 UA: 浏览器样式 (见 [`safehttp::browser_user_agent`]), 末尾附 CZLMail/版本。
fn remote_image_user_agent(os: &str, app_version: &str) -> String {
    let mut ua = safehttp::browser_user_agent(os);
    let v = app_version.strip_prefix('v').unwrap_or(app_version);
    if !v.is_empty() {
        ua.push_str(" CZLMail/");
        ua.push_str(v);
    }
    ua
}

/// 下载远程图片失败的原因 (只进日志)。
#[derive(Debug, thiserror::Error)]
pub(super) enum FetchError {
    #[error(transparent)]
    Http(#[from] safehttp::SafeHttpError),
    #[error("read body")]
    Body(#[source] reqwest::Error),
    #[error("status {0}")]
    Status(u16),
    #[error("image too large")]
    TooLarge,
}

/// 下载一张远程图片, 返回内容与嗅探出的类型 (不是图片时为 `None`)。
async fn fetch_remote_image(
    client: &Client,
    target: &Url,
    user_agent: &str,
) -> Result<(Vec<u8>, Option<&'static str>), FetchError> {
    let mut req = reqwest::Request::new(reqwest::Method::GET, target.clone());
    if let Ok(v) = HeaderValue::from_str(user_agent) {
        req.headers_mut().insert(USER_AGENT, v);
    }
    req.headers_mut().insert(
        ACCEPT,
        HeaderValue::from_static("image/avif,image/webp,image/*,*/*;q=0.8"),
    );
    let mut resp = client.execute(req).await?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(FetchError::Status(resp.status().as_u16()));
    }
    let declared = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let (data, err) = safehttp::read_limited(&mut resp, MAX_REMOTE_IMAGE_BYTES + 1).await;
    if let Some(err) = err {
        return Err(FetchError::Body(err));
    }
    if data.len() > MAX_REMOTE_IMAGE_BYTES {
        return Err(FetchError::TooLarge);
    }
    let kind = imgcache::image_type(&data, &declared);
    Ok((data, kind))
}

/// http 地址先试同一地址的 https, 只有它失败 (证书不对、站点不支持 https、不是图片) 才退回原来的 http:
/// 很多新闻信只写 http 地址, 站点本身却早已支持 https。
async fn fetch_remote_image_upgrading(
    client: &Client,
    u: &Url,
    user_agent: &str,
) -> Result<(Vec<u8>, Option<&'static str>), FetchError> {
    if u.scheme() == "https" {
        return fetch_remote_image(client, u, user_agent).await;
    }
    let mut secure = u.clone();
    if secure.set_scheme("https").is_ok()
        && let Ok((data, Some(kind))) = fetch_remote_image(client, &secure, user_agent).await
    {
        return Ok((data, Some(kind)));
    }
    fetch_remote_image(client, u, user_agent).await
}

impl App {
    /// 图片缓存; 第一次用到时建好。
    pub(super) fn images(&self) -> &Images {
        self.compose.images.get_or_init(|| {
            let client = Client::new(Duration::from_secs(20))
                .inspect_err(|err| tracing::warn!(%err, "remote image client"))
                .ok();
            let base = self
                .local_base_override()
                .or_else(attachment_local::user_cache_base);
            let cache = match base {
                Some(base) => Some(Cache::new(base.join("images"), imgcache::DEFAULT_MAX_BYTES)),
                None => {
                    tracing::warn!("image cache disabled: no cache dir");
                    None
                }
            };
            Images { cache, client }
        })
    }

    /// 代理邮件正文里的远程图片, 返回内容与类型; `None` 时回 404, 下载失败回 502。
    ///
    /// 只有用户已允许加载图片的邮件才会改写到这里 (屏蔽状态下 src 在清洗时就拆掉了)。
    /// 与直连相比: 不带 Referer 与 Cookie, 只连公网地址, 只返回嗅探得出的图片。
    pub(super) async fn remote_image(
        self: &Arc<Self>,
        u: &Url,
    ) -> Result<Option<(Vec<u8>, String)>, FetchError> {
        let key = format!("remote:{u}");
        let images = self.images();
        if let Some((data, kind)) = images.cache.as_ref().and_then(|c| c.get(&key)) {
            return Ok(Some((data, kind)));
        }
        let Some(client) = &images.client else {
            return Ok(None);
        };
        let ua = remote_image_user_agent("", &self.version);
        let (data, kind) = fetch_remote_image_upgrading(client, u, &ua).await?;
        let Some(kind) = kind else {
            // 只记主机: 完整地址里常带收件人标识。
            tracing::warn!(
                host = u.host_str().unwrap_or_default(),
                "remote image not an image"
            );
            return Ok(None);
        };
        if let Some(cache) = &images.cache
            && let Err(err) = cache.put(&key, kind, &data)
        {
            tracing::warn!(%err, "cache remote image");
        }
        Ok(Some((data, kind.to_owned())))
    }

    /// 内嵌图片的预览: 先查缓存, 没有再下载并存起来。blob 内容不可变, 不用过期。
    pub(super) async fn cached_blob(
        self: &Arc<Self>,
        account_id: &str,
        blob_id: &str,
    ) -> AppResult<Vec<u8>> {
        let key = format!("blob:{account_id}/{blob_id}");
        if let Some((data, _)) = self.images().cache.as_ref().and_then(|c| c.get(&key)) {
            return Ok(data);
        }
        let mut data = match self
            .read_blob(account_id, blob_id, Some(MAX_PREVIEW_BYTES))
            .await
        {
            Ok(data) => data,
            Err(
                super::attachment::BlobError::Open(err) | super::attachment::BlobError::Read(err),
            ) => {
                return Err(err);
            }
        };
        data.truncate(usize::try_from(MAX_PREVIEW_BYTES).unwrap_or(usize::MAX));
        // 只缓存真是图片的内容: 界面按文件名猜成图片的部件可能不是 (会被拒绝显示), 不占图片缓存。
        if imgcache::image_type(&data, "").is_some()
            && let Some(cache) = &self.images().cache
            && let Err(err) = cache.put(&key, "application/octet-stream", &data)
        {
            tracing::warn!(%err, "cache blob");
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
    };

    use super::*;
    use crate::app::testing::TestApp;

    /// 1x1 透明 GIF。
    pub(crate) const TINY_GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

    fn any_ip(_: IpAddr) -> bool {
        true
    }

    /// 只说明文 HTTP 的本机服务器: 记下每个请求的 User-Agent, 回一张 GIF; TLS 握手直接断开。
    async fn plain_server() -> (Url, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!(
            "http://{}/logo.gif",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                        // TLS ClientHello: 不是明文请求, 断开让客户端握手失败。
                        if buf.first() == Some(&0x16) {
                            return;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let ua = head
                        .lines()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
                                .map(|(_, v)| v.trim().to_owned())
                        })
                        .unwrap_or_default();
                    let _ = tx.send(ua);
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/gif\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        TINY_GIF.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(TINY_GIF);
                    let _ = stream.write_all(&out).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (url, rx)
    }

    fn client() -> Client {
        Client::with_check(Duration::from_secs(5), any_ip).unwrap()
    }

    /// 远程图片的 UA 必须带平台标识, 否则 CloudFront 等会返回空的 404; 请求头里要真的带上它。
    #[tokio::test]
    async fn test_remote_image_user_agent() {
        for (os, platform) in [
            ("windows", "(Windows NT 10.0; Win64; x64)"),
            ("darwin", "(Macintosh; Intel Mac OS X 10_15_7)"),
            ("linux", "(X11; Linux x86_64)"),
            ("ios", "(iPhone; CPU iPhone OS 18_0 like Mac OS X)"),
            ("android", "(Linux; Android 10; K)"),
        ] {
            let ua = remote_image_user_agent(os, "v2026.12.10");
            assert!(
                ua.starts_with(&format!("Mozilla/5.0 {platform} AppleWebKit/")),
                "{os}: {ua}"
            );
            assert!(
                ua.ends_with(" Safari/537.36 CZLMail/2026.12.10"),
                "{os}: {ua}"
            );
            assert!(!ua.contains("compatible"));
        }
        assert!(!remote_image_user_agent("windows", "").contains("CZLMail"));

        let (url, mut sent) = plain_server().await;
        let ua = remote_image_user_agent("", "v2026.12.10");
        fetch_remote_image(&client(), &url, &ua).await.unwrap();
        let got = sent.recv().await.unwrap();
        assert!(
            got.contains("AppleWebKit/") && got.contains("CZLMail/"),
            "{got}"
        );
    }

    /// 站点不支持 https 时 (同一端口上的明文服务器, TLS 握手失败) 退回原来的 http 地址。
    #[tokio::test]
    async fn test_fetch_remote_image_falls_back_to_http() {
        let (url, mut sent) = plain_server().await;
        let (data, kind) = fetch_remote_image_upgrading(&client(), &url, "ua")
            .await
            .unwrap();
        assert_eq!((kind, data.len()), (Some("image/gif"), TINY_GIF.len()));
        sent.recv().await.unwrap();
        assert!(sent.try_recv().is_err(), "http server hit more than once");
    }

    /// https 地址不做任何改写, 失败就是失败。
    #[tokio::test]
    async fn test_fetch_remote_image_https_no_fallback() {
        let (url, _sent) = plain_server().await;
        let mut secure = url.clone();
        secure.set_scheme("https").unwrap();
        assert!(
            fetch_remote_image_upgrading(&client(), &secure, "ua")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn image_cache_size_and_clear() {
        let t = TestApp::new();
        t.app.set_local_base(t.dir.path().to_path_buf());
        assert_eq!(
            t.app.call("GetImageCacheSize", vec![]).await.unwrap(),
            json!(0)
        );
        let cache = t.app.images().cache.as_ref().unwrap();
        cache.put("blob:acc/x", "image/gif", TINY_GIF).unwrap();
        assert!(
            t.app
                .call("GetImageCacheSize", vec![])
                .await
                .unwrap()
                .as_i64()
                .unwrap()
                > 0
        );
        assert_eq!(
            t.app.call("ClearImageCache", vec![]).await.unwrap(),
            Value::Null
        );
        assert_eq!(
            t.app.call("GetImageCacheSize", vec![]).await.unwrap(),
            json!(0)
        );
    }
}
