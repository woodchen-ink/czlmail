//! 本地路径 (Go `avatars.go` 的 `assetHandler` 与各 `serve*`): 头像代理、附件预览、远程图片代理、联系人照片、笔记附件。
//!
//! 这些路径与应用同源, 是安全敏感点 (仓库 CLAUDE.md「安全边界 / 本地路径」):
//! - 只允许位图与纯文本内联, 其余强制 `Content-Disposition: attachment`; 一律 `nosniff`;
//!   内联的响应带 `Content-Security-Policy: sandbox`。放行 HTML / SVG 内联等于让附件脚本调用全部内核方法。
//! - 按图片请求时类型以内容为准, 认不出是图片回 415。
//! - 一律 `Cache-Control: no-store`: WebView 复用缓存的响应时图片经常是坏的, 这些路径背后各有自己的缓存。

use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use url::Url;

use super::{
    App,
    attachment::{BlobError, MAX_PREVIEW_BYTES, normalize_type, previewable},
    eml::is_eml_id,
};
use crate::{
    avatar::{self, AvatarCache},
    imgcache,
    local_http::{LocalHttp, LocalRequest, LocalResponse},
    store::SETTING_SENDER_AVATARS,
};

/// 附件预览, 形如 /czl-blob?account=c&blob=xxx&type=image/png。
const BLOB_PATH: &str = "/czl-blob";
/// 远程图片代理, 形如 /czl-remote?url=https%3A%2F%2F...。
const REMOTE_IMAGE_PATH: &str = "/czl-remote";
/// 联系人照片 (data URI 或服务器 blob)。
const CONTACT_PHOTO_PATH: &str = "/czl-contact-photo";
/// 笔记里的附件 (图片、PDF)。
const NOTE_RESOURCE_PATH: &str = "/czl-note-resource";

const NO_STORE: &str = "no-store";
const BLOB_CSP: &str =
    "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'";
const IMAGE_CSP: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'";

#[async_trait::async_trait]
impl LocalHttp for App {
    async fn serve(&self, request: LocalRequest) -> LocalResponse {
        let Some(app) = self.arc() else {
            return LocalResponse::empty(503);
        };
        let query = Query::parse(request.query());
        match request.path() {
            avatar::PATH => app.serve_avatar(&request).await,
            BLOB_PATH => app.serve_blob(&query).await,
            REMOTE_IMAGE_PATH => app.serve_remote_image(&query).await,
            CONTACT_PHOTO_PATH => app.serve_contact_photo(&query).await,
            NOTE_RESOURCE_PATH => serve_note_resource(&request),
            _ => not_found(),
        }
    }
}

/// 查询串 (同 Go 的 `url.Values.Get`: 同名取第一个, 没有为空串)。
struct Query(Vec<(String, String)>);

impl Query {
    fn parse(raw: &str) -> Self {
        Self(
            url::form_urlencoded::parse(raw.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        )
    }

    fn get(&self, key: &str) -> &str {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v.as_str())
    }
}

fn response(status: u16, headers: &[(&str, &str)], body: Vec<u8>) -> LocalResponse {
    LocalResponse {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        body,
    }
}

/// 同 Go 的 `http.Error`: 纯文本说明, 不许嗅探。
fn error_text(status: u16, text: &str) -> LocalResponse {
    response(
        status,
        &[
            ("Content-Type", "text/plain; charset=utf-8"),
            ("X-Content-Type-Options", "nosniff"),
            ("Cache-Control", NO_STORE),
        ],
        format!("{text}\n").into_bytes(),
    )
}

fn not_found() -> LocalResponse {
    error_text(404, "404 page not found")
}

/// 图片响应 (远程图片、联系人照片共用的头)。
fn image_response(kind: &str, csp: &str, data: Vec<u8>) -> LocalResponse {
    response(
        200,
        &[
            ("Content-Type", kind),
            ("X-Content-Type-Options", "nosniff"),
            ("Content-Security-Policy", csp),
            ("Cache-Control", NO_STORE),
        ],
        data,
    )
}

/// 笔记附件。
// 待接: notes.note_service —— 笔记领域在 App 上提供笔记服务后, 按 vault / note / path 取附件,
// 用 `notes::preview_type` 只放行位图与 PDF, 超过 `notes::MAX_ATTACHMENT` 回 413,
// 头为 Content-Disposition: inline、nosniff、no-store、CSP default-src 'none'。现在同 Go 在笔记服务不可用时回 503。
fn serve_note_resource(request: &LocalRequest) -> LocalResponse {
    if request.method != "GET" {
        return LocalResponse::empty(405);
    }
    error_text(503, "unavailable")
}

/// 联系人卡片里第一张照片: data URI 或服务器 blob (同 Go `contactFormFrom` 取照片的规则: 按 media 的 key 排序)。
// 待接: contacts.contact_form —— 通讯录领域的表单解析接入后可改为调它。
fn contact_photo(raw: &str) -> Option<Photo> {
    let card: serde_json::Value = serde_json::from_str(raw).ok()?;
    let media = card.get("media")?.as_object()?;
    let mut keys: Vec<&String> = media.keys().collect();
    keys.sort();
    for k in keys {
        let m = &media[k.as_str()];
        if m.get("kind").and_then(|v| v.as_str()) != Some("photo") {
            continue;
        }
        let uri = m.get("uri").and_then(|v| v.as_str()).unwrap_or_default();
        let blob = m.get("blobId").and_then(|v| v.as_str()).unwrap_or_default();
        if uri.starts_with("data:") {
            return Some(Photo::Data(uri.to_owned()));
        }
        if !blob.is_empty() {
            return Some(Photo::Blob(blob.to_owned()));
        }
        return None;
    }
    None
}

enum Photo {
    Data(String),
    Blob(String),
}

/// 解开 `data:<类型>;base64,<内容>`。
fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:")?;
    let (header, body) = rest.split_once(',')?;
    header.strip_suffix(";base64")?;
    STANDARD.decode(body).ok()
}

/// 联系人照片只输出这几种位图 (Go 的 `http.DetectContentType` 结果): 与应用同源的路径, SVG 之类一律拒绝。
fn photo_type(data: &[u8]) -> Option<&'static str> {
    imgcache::image_type(data, "").filter(|t| {
        matches!(
            *t,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        )
    })
}

impl App {
    /// 头像服务, 第一次用到时建好。缓存库以函数形式传入: 启动时库可能还没打开。
    fn avatar_service(&self) -> Option<&avatar::Service> {
        self.compose
            .avatars
            .get_or_init(|| {
                let (for_store, for_enabled) = (self.this.clone(), self.this.clone());
                avatar::Service::new(
                    move || {
                        let app = for_store.upgrade()?;
                        let store = app.read_state().store.clone()?;
                        Some(store as Arc<dyn AvatarCache>)
                    },
                    move || {
                        for_enabled
                            .upgrade()
                            .and_then(|app| app.store().ok())
                            .and_then(|s| s.bool_setting(SETTING_SENDER_AVATARS, true).ok())
                            .unwrap_or(false)
                    },
                )
                .inspect_err(|err| tracing::warn!(%err, "avatar service disabled"))
                .ok()
            })
            .as_ref()
    }

    /// 为刚同步到的邮件的发件人预先取头像 (Go 的 `warmAvatars`, 由同步回调调用)。
    pub(crate) fn warm_avatars(&self, senders: &[String]) {
        if let Some(svc) = self.avatar_service() {
            svc.warm(senders);
        }
    }

    async fn serve_avatar(self: &Arc<Self>, request: &LocalRequest) -> LocalResponse {
        let Some(svc) = self.avatar_service() else {
            return not_found();
        };
        match svc.serve(request.path(), request.query()).await {
            Some(img) => LocalResponse {
                status: 200,
                headers: img
                    .headers()
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v))
                    .collect(),
                body: img.body,
            },
            None => not_found(),
        }
    }

    /// 要按图片预览的部件: 服务器上的 blob 走磁盘缓存, .eml 的部件在内存里直接读。
    async fn preview_image(self: &Arc<Self>, account_id: &str, blob_id: &str) -> Option<Vec<u8>> {
        if !is_eml_id(blob_id) {
            return self
                .cached_blob(account_id, blob_id)
                .await
                .inspect_err(|err| tracing::warn!(error = %err, "preview image"))
                .ok();
        }
        let mut data = self
            .read_blob(account_id, blob_id, Some(MAX_PREVIEW_BYTES))
            .await
            .ok()?;
        data.truncate(usize::try_from(MAX_PREVIEW_BYTES).unwrap_or(usize::MAX));
        Some(data)
    }

    /// 附件预览。
    async fn serve_blob(self: &Arc<Self>, q: &Query) -> LocalResponse {
        let (account, blob) = (q.get("account"), q.get("blob"));
        let content_type = normalize_type(q.get("type"));
        if account.is_empty() || blob.is_empty() {
            return not_found();
        }

        // 图片 (正文里的 cid 内嵌图片、附件缩略图) 走磁盘缓存, 再打开邮件不重新下载。.eml 的部件本来就在内存里。
        if content_type.starts_with("image/") && previewable(&content_type) {
            let Some(data) = self.preview_image(account, blob).await else {
                return error_text(502, "download failed");
            };
            // 类型以内容为准: 有的发件方把正文图片标成 application/octet-stream, 界面只能按文件名猜成图片。
            // 猜错了 (内容不是图片) 就不当图片返回。声明为空时不认 SVG, 不会放出能执行脚本的类型。
            let Some(sniffed) = imgcache::image_type(&data, "") else {
                return error_text(415, "not an image");
            };
            return response(
                200,
                &[
                    ("X-Content-Type-Options", "nosniff"),
                    ("Cache-Control", NO_STORE),
                    ("Content-Type", sniffed),
                    ("Content-Security-Policy", BLOB_CSP),
                ],
                data,
            );
        }

        let mut data = match self.read_blob(account, blob, Some(MAX_PREVIEW_BYTES)).await {
            Ok(data) => data,
            Err(BlobError::Open(err)) => {
                tracing::warn!(error = %err, "serve blob");
                return error_text(502, "download failed");
            }
            Err(BlobError::Read(err)) => {
                // Go 版此时响应头已发出, 只记日志; 这里整块返回, 读到一半失败按下载失败处理。
                tracing::warn!(error = %err, "serve blob");
                return error_text(502, "download failed");
            }
        };
        data.truncate(usize::try_from(MAX_PREVIEW_BYTES).unwrap_or(usize::MAX));
        // 不许浏览器按内容嗅探出另一种类型, 否则一个声称是 text/plain 的 HTML 仍会被渲染。
        if previewable(&content_type) {
            // sandbox 让被直接打开的响应处于无脚本、无同源的环境。
            response(
                200,
                &[
                    ("X-Content-Type-Options", "nosniff"),
                    ("Cache-Control", NO_STORE),
                    ("Content-Type", &content_type),
                    ("Content-Security-Policy", BLOB_CSP),
                ],
                data,
            )
        } else {
            response(
                200,
                &[
                    ("X-Content-Type-Options", "nosniff"),
                    ("Cache-Control", NO_STORE),
                    ("Content-Type", "application/octet-stream"),
                    ("Content-Disposition", "attachment"),
                ],
                data,
            )
        }
    }

    /// 远程图片代理。
    async fn serve_remote_image(self: &Arc<Self>, q: &Query) -> LocalResponse {
        let Ok(u) = Url::parse(q.get("url")) else {
            return not_found();
        };
        if !matches!(u.scheme(), "https" | "http") || u.host_str().is_none_or(str::is_empty) {
            return not_found();
        }
        match self.remote_image(&u).await {
            Ok(Some((data, kind))) => image_response(&kind, IMAGE_CSP, data),
            Ok(None) => not_found(),
            Err(err) => {
                // 只记主机: 完整地址里常带收件人标识。
                tracing::warn!(host = u.host_str().unwrap_or_default(), error = %err, "fetch remote image");
                error_text(502, "fetch failed")
            }
        }
    }

    /// 联系人照片: data URI 或服务器 blob, 统一经此输出。
    async fn serve_contact_photo(self: &Arc<Self>, q: &Query) -> LocalResponse {
        let (account, id) = (q.get("account").to_owned(), q.get("id").to_owned());
        let lookup = (account.clone(), id);
        let photo = self
            .blocking(move |a| Ok(a.store()?.contact(&lookup.0, &lookup.1)?))
            .await
            .ok()
            .and_then(|raw| contact_photo(&raw));
        let data = match photo {
            Some(Photo::Data(uri)) => decode_data_uri(&uri),
            Some(Photo::Blob(blob)) => self.read_blob(&account, &blob, Some(5 << 20)).await.ok(),
            None => None,
        };
        let Some(data) = data else {
            return not_found();
        };
        let Some(kind) = photo_type(&data) else {
            return not_found();
        };
        image_response(kind, "sandbox", data)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::testing::TestApp;

    fn get(path: &str) -> LocalRequest {
        LocalRequest {
            method: "GET".into(),
            path_and_query: path.into(),
            headers: Vec::new(),
        }
    }

    fn header<'a>(r: &'a LocalResponse, name: &str) -> &'a str {
        r.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v.as_str())
    }

    fn blob_url(account: &str, blob: &str, kind: &str) -> String {
        let q: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("account", account)
            .append_pair("blob", blob)
            .append_pair("type", kind)
            .finish();
        format!("{BLOB_PATH}?{q}")
    }

    const EML_SAMPLE: &[u8] = b"From: Bob <bob@example.com>\r\n\
        To: you@example.com\r\n\
        Subject: hello\r\n\
        Content-Type: multipart/related; boundary=r\r\n\
        \r\n\
        --r\r\n\
        Content-Type: text/html\r\n\
        \r\n\
        <img src=\"cid:img@x\">\r\n\
        --r\r\n\
        Content-Type: image/png\r\n\
        Content-ID: <img@x>\r\n\
        \r\n\
        \x89PNG\r\n\x1a\ndata\r\n\
        --r\r\n\
        Content-Type: text/html; name=page.html\r\n\
        Content-Disposition: attachment; filename=page.html\r\n\
        \r\n\
        <script>alert(1)</script>\r\n\
        --r--\r\n";

    /// .eml 的部件照服务器附件的预览规则返回 (Go 的 TestEmlRegistryServesPartsWithPreviewRules 里经 /czl-blob 的部分)。
    #[tokio::test]
    async fn eml_parts_follow_preview_rules() {
        let t = TestApp::new();
        let d = t
            .app
            .register_eml(EML_SAMPLE.to_vec(), "acc".into())
            .unwrap();
        let id = d["id"].as_str().unwrap();
        let blob = |i: usize| d["attachments"][i]["blobId"].as_str().unwrap().to_owned();

        let img = t
            .app
            .serve(get(&blob_url("acc", &blob(0), "image/png")))
            .await;
        assert_eq!(img.status, 200);
        assert_eq!(header(&img, "Content-Type"), "image/png");
        assert!(img.body.starts_with(b"\x89PNG"));
        assert_eq!(header(&img, "Cache-Control"), "no-store");
        assert_eq!(header(&img, "X-Content-Type-Options"), "nosniff");
        assert!(header(&img, "Content-Security-Policy").starts_with("sandbox"));

        // HTML 附件不许内联: 与服务器上的附件同一条安全边界。
        let page = t
            .app
            .serve(get(&blob_url("acc", &blob(1), "text/html")))
            .await;
        assert_eq!(header(&page, "Content-Type"), "application/octet-stream");
        assert_eq!(header(&page, "Content-Disposition"), "attachment");
        assert_eq!(header(&page, "X-Content-Type-Options"), "nosniff");

        let out = t
            .app
            .serve(get(&blob_url("acc", &format!("{id}:9"), "image/png")))
            .await;
        assert_ne!(out.status, 200, "out-of-range part served");
        assert_eq!(t.app.serve(get("/czl-blob?account=acc")).await.status, 404);
        assert_eq!(t.app.serve(get("/czl-unknown")).await.status, 404);

        let raw = t.app.raw_message_of("acc", id).await.unwrap();
        assert_eq!(raw, EML_SAMPLE);
    }

    /// 正文图片按文件名猜成图片请求 (原本标成 application/octet-stream): 返回的类型以内容为准, 不是图片就不返回
    /// (Go 的 TestServeBlobImageTypeFollowsContent)。
    #[tokio::test]
    async fn test_serve_blob_image_type_follows_content() {
        let t = TestApp::new();
        t.app.set_local_base(t.dir.path().to_path_buf());
        let cache = t.app.images().cache.as_ref().unwrap();
        let jpg = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00rest".to_vec();
        let mut avif = vec![0, 0, 0, 0x1c];
        avif.extend_from_slice(b"ftypavif\x00\x00\x00\x00");
        for (blob, data) in [
            ("photo", jpg.clone()),
            ("html", b"<html><script>alert(1)</script></html>".to_vec()),
            ("avif", avif),
        ] {
            cache
                .put(
                    &format!("blob:acc/{blob}"),
                    "application/octet-stream",
                    &data,
                )
                .unwrap();
        }

        // 名为 .png、内容是 JPEG: 照样显示, 类型按内容。
        let w = t
            .app
            .serve(get(&blob_url("acc", "photo", "image/png")))
            .await;
        assert_eq!((w.status, header(&w, "Content-Type")), (200, "image/jpeg"));
        assert_eq!(w.body, jpg);
        // 名为图片、内容不是图片: 不当图片返回。
        let w = t
            .app
            .serve(get(&blob_url("acc", "html", "image/png")))
            .await;
        assert_eq!(w.status, 415);
        assert!(!w.body.starts_with(b"<html>"));
        // 标成 PNG、内容是 AVIF: 预览类型表里没有它, 但按内容认得出是位图, 照样显示。
        let w = t
            .app
            .serve(get(&blob_url("acc", "avif", "image/png")))
            .await;
        assert_eq!((w.status, header(&w, "Content-Type")), (200, "image/avif"));
        // 没有会话、缓存里也没有: 502。
        let w = t
            .app
            .serve(get(&blob_url("acc", "nope", "image/png")))
            .await;
        assert_eq!(w.status, 502);
    }

    #[tokio::test]
    async fn remote_image_rejects_non_http_urls() {
        let t = TestApp::new();
        for q in [
            "",
            "url=javascript%3Aalert(1)",
            "url=file%3A%2F%2F%2Fetc%2Fpasswd",
            "url=https%3A%2F%2F",
        ] {
            let r = t.app.serve(get(&format!("{REMOTE_IMAGE_PATH}?{q}"))).await;
            assert_eq!(r.status, 404, "{q}");
        }
    }

    #[tokio::test]
    async fn contact_photo_serves_bitmaps_only() {
        let t = TestApp::new();
        let png = b"\x89PNG\r\n\x1a\nxx".to_vec();
        let card = |uri: &str| {
            json!({"@type": "Card", "media": {"b": {"kind": "photo", "uri": uri}, "a": {"kind": "logo", "uri": "data:x"}}})
                .to_string()
        };
        let ok = card(&format!("data:image/png;base64,{}", STANDARD.encode(&png)));
        let svg = card(&format!(
            "data:image/svg+xml;base64,{}",
            STANDARD.encode("<svg onload=alert(1)>")
        ));
        assert!(matches!(contact_photo(&ok), Some(Photo::Data(_))));
        assert_eq!(decode_data_uri("data:image/png,abc"), None);
        assert_eq!(photo_type(&png), Some("image/png"));
        assert_eq!(photo_type(b"<svg onload=alert(1)>"), None);
        assert!(contact_photo(&svg).is_some());
        assert!(
            contact_photo(r#"{"media":{"a":{"kind":"photo","blobId":"B1"}}}"#)
                .is_some_and(|p| matches!(p, Photo::Blob(b) if b == "B1"))
        );
        // 联系人不在缓存里: 404。
        let r = t
            .app
            .serve(get(&format!("{CONTACT_PHOTO_PATH}?account=a&id=x")))
            .await;
        assert_eq!(r.status, 404);
        let r = t
            .app
            .serve(LocalRequest {
                method: "POST".into(),
                ..get(NOTE_RESOURCE_PATH)
            })
            .await;
        assert_eq!(r.status, 405);
    }

    #[tokio::test]
    async fn avatars_off_return_not_found() {
        let t = TestApp::new();
        t.store()
            .write(|tx| crate::store::set_bool_setting(tx, SETTING_SENDER_AVATARS, false))
            .unwrap();
        let r = t
            .app
            .serve(get("/czl-avatar?email=someone%40example.org"))
            .await;
        assert_eq!(r.status, 404);
        assert_eq!(header(&r, "Cache-Control"), "no-store");
    }
}
