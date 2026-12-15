//! 附件的上传、另存与读取 (Go `api_attachment.go` 与 `eml_files.go` 的 `openBlob` / `emailDetail`)。
//!
//! blob 的读取一律经 [`App::read_blob`] / [`App::write_blob_to`]: .eml 的部件从内存取 (见 [`super::eml`]),
//! 其余从服务器下载。

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{App, Args, args::reply, attachment_local::safe_filename, eml::is_eml_id};
use crate::{
    AppError, AppResult, gostrings,
    shell::FileDialog,
    store::{Address, Attachment},
};

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "SaveAttachment",
    "AddAttachments",
    "AttachPaths",
    "UploadInlineImage",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SaveAttachment" => {
            async {
                let (account, blob, name): (String, String, String) =
                    (args.get(0)?, args.get(1)?, args.get(2)?);
                reply(app.save_attachment(&account, &blob, &name).await?)
            }
            .await
        }
        "AddAttachments" => {
            async { reply(app.add_attachments(&args.get::<String>(0)?).await?) }.await
        }
        "AttachPaths" => {
            async {
                let account: String = args.get(0)?;
                let paths: Option<Vec<String>> = args.get(1)?;
                reply(
                    app.attach_paths(&account, &paths.unwrap_or_default())
                        .await?,
                )
            }
            .await
        }
        "UploadInlineImage" => {
            async {
                let (account, name, content_type, data): (String, String, String, String) =
                    (args.get(0)?, args.get(1)?, args.get(2)?, args.get(3)?);
                reply(
                    app.upload_inline_image(&account, &name, &content_type, &data)
                        .await?,
                )
            }
            .await
        }
        _ => return None,
    })
}

/// 写信正文里可以内嵌的图片类型 (粘贴的截图、复制的图片)。
const INLINE_IMAGE_TYPES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
];

/// 经预览路径读取的大小上限。更大的附件只能保存到本地查看。
pub(super) const MAX_PREVIEW_BYTES: u64 = 25 << 20;

/// 允许在应用内联显示的类型。
///
/// 这是安全边界而不是功能清单: 预览路径与应用同源, 一个按 text/html 或
/// image/svg+xml 内联返回的附件可以执行脚本, 进而调用暴露给界面的全部内核方法 ——
/// 包括发信与删信。因此只放行不会执行代码的类型, 其余一律按下载处理。
///
/// PDF 不在其中: WebView 的 PDF 查看器加载不了本地路径提供的资源, 交给系统程序打开。
pub(super) fn previewable(content_type: &str) -> bool {
    matches!(
        content_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "text/plain"
    )
}

/// 去掉参数、转小写 (Go 的 `normalizeType`)。
pub(super) fn normalize_type(t: &str) -> String {
    let t = gostrings::to_lower(t.trim());
    match t.split_once(';') {
        Some((head, _)) => head.trim().to_owned(),
        None => t,
    }
}

/// 读 blob 失败: 打不开 (没有会话、服务器拒绝) 与读到一半出错分开, 调用方报的码不同。
#[derive(Debug)]
pub(super) enum BlobError {
    Open(AppError),
    Read(AppError),
}

/// 阅读栏一封邮件里附件相关的部分: .eml 从内存取, 其余从缓存库取。
pub(super) struct AttachmentView {
    pub(super) subject: String,
    pub(super) from: Vec<Address>,
    pub(super) attachments: Vec<Attachment>,
}

/// 从 .eml 的详情 (JSON) 里取附件相关的字段。
#[derive(Deserialize)]
struct ViewJson {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    subject: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    from: Vec<Address>,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    attachments: Vec<Attachment>,
}

/// 已上传到服务器、可被邮件引用的附件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UploadedAttachment {
    blob_id: String,
    #[serde(rename = "type")]
    kind: String,
    name: String,
    size: i64,
}

/// 人看的大小 (Go 的 `humanSize`): 1 MB 起一位小数, 以下按 KB 取整。
pub(super) fn human_size(n: i64) -> String {
    const MB: i64 = 1 << 20;
    if n >= MB {
        format!("{:.1} MB", n as f64 / MB as f64)
    } else {
        format!("{} KB", n / 1024)
    }
}

/// 文件名里的扩展名 (含点), 同 Go 的 `filepath.Ext`。
pub(super) fn file_ext(name: &str) -> &str {
    let base_start = name.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let base = &name[base_start..];
    base.rfind('.').map_or("", |i| &base[i..])
}

/// 附件类型优先按扩展名定。服务器通常只能回 application/octet-stream,
/// 收件人的客户端据此无法预览, 甚至不知道该用什么程序打开。
pub(super) fn attachment_type(path: &str, server_type: &str) -> String {
    let ext = gostrings::to_lower(file_ext(path));
    if let Some(t) = ext
        .strip_prefix('.')
        .and_then(|e| mime_guess::from_ext(e).first_raw())
    {
        return normalize_type(t);
    }
    if !server_type.is_empty() {
        return normalize_type(server_type);
    }
    "application/octet-stream".to_owned()
}

/// 路径的最后一段 (Go 的 `filepath.Base` 在这里的用法: 本机文件路径)。
fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

impl App {
    /// 按 账号 + 邮件 id 读邮件里附件相关的部分: .eml 从内存取, 其余从缓存库取。
    pub(super) async fn attachment_view(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
    ) -> AppResult<AttachmentView> {
        let (account, email) = (account_id.to_owned(), email_id.to_owned());
        self.blocking(move |a| {
            if is_eml_id(&email) {
                let v: ViewJson = serde_json::from_value(a.eml_detail(&email)?).map_err(|err| {
                    tracing::error!(%err, "decode eml detail");
                    AppError::new(2997, "decode email detail")
                })?;
                return Ok(AttachmentView {
                    subject: v.subject,
                    from: v.from,
                    attachments: v.attachments,
                });
            }
            let d = a.store()?.email(&account, &email)?;
            Ok(AttachmentView {
                subject: d.summary.subject,
                from: d.summary.from,
                attachments: d.attachments,
            })
        })
        .await
    }

    /// 读整个 blob (Go 的 `openBlob` + 读完)。`cap` 有值时最多读 `cap + 1` 字节就停:
    /// 调用方据此判断超限或截断, 不把超大的附件整个读进内存。
    pub(super) async fn read_blob(
        self: &Arc<Self>,
        account_id: &str,
        blob_id: &str,
        cap: Option<u64>,
    ) -> Result<Vec<u8>, BlobError> {
        let keep = |len: usize| match cap {
            Some(c) => len.min(usize::try_from(c.saturating_add(1)).unwrap_or(usize::MAX)),
            None => len,
        };
        if is_eml_id(blob_id) {
            let mut data = self.eml_blob(blob_id).map_err(BlobError::Open)?;
            data.truncate(keep(data.len()));
            return Ok(data);
        }
        let s = self
            .route(account_id)
            .await
            .and_then(|r| r.syncer())
            .map_err(BlobError::Open)?;
        let mut dl = s
            .download_blob(account_id, blob_id)
            .await
            .map_err(|e| BlobError::Open(e.into()))?;
        let mut out = Vec::new();
        while let Some(chunk) = dl
            .chunk()
            .await
            .map_err(|e| BlobError::Read(AppError::from(e)))?
        {
            out.extend_from_slice(&chunk);
            if cap.is_some() && keep(out.len()) < out.len() {
                out.truncate(keep(out.len()));
                break;
            }
        }
        Ok(out)
    }

    /// 把 blob 写进 `path`: 先写 `.part` 再改名, 中途失败不会留下一个看起来完整、实际被截断的文件。
    /// 打不开 blob 的错误原样返回, 下载中途出错报 2072, 写文件出错报 2071。服务器上的 blob 边下边写, 不整个读进内存。
    pub(super) async fn write_blob_to(
        self: &Arc<Self>,
        account_id: &str,
        blob_id: &str,
        path: &Path,
    ) -> AppResult<()> {
        if is_eml_id(blob_id) {
            let data = self.eml_blob(blob_id)?;
            let path = path.to_path_buf();
            return self.blocking(move |_| write_via_part(&path, &data)).await;
        }
        let s = self.route(account_id).await?.syncer()?;
        stream_blob_to(&s, account_id, blob_id, path).await
    }

    /// 把附件保存到用户选择的位置。返回保存路径, 用户取消时返回空串 (网盘文件另存也走这里)。
    pub(super) async fn save_attachment(
        self: &Arc<Self>,
        account_id: &str,
        blob_id: &str,
        name: &str,
    ) -> AppResult<String> {
        if !is_eml_id(blob_id) {
            self.route(account_id).await?.syncer()?;
        }
        let dialog = FileDialog {
            title: self.t("保存附件", &[]),
            default_filename: safe_filename(name),
            filters: Vec::new(),
        };
        let Some(path) = self.save_file_dialog(dialog).await.map_err(|err| {
            tracing::warn!(error = %err, "open save dialog");
            AppError::new(2070, "open save dialog")
        })?
        else {
            return Ok(String::new());
        };
        self.write_blob_to(account_id, blob_id, &path).await?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// 让用户选择文件并上传, 返回可附加到邮件的引用。
    async fn add_attachments(
        self: &Arc<Self>,
        account_id: &str,
    ) -> AppResult<Vec<UploadedAttachment>> {
        let dialog = FileDialog {
            title: self.t("添加附件", &[]),
            ..FileDialog::default()
        };
        let paths = self.open_files_dialog(dialog).await.map_err(|err| {
            tracing::warn!(error = %err, "open file dialog");
            AppError::new(2073, "open file dialog")
        })?;
        let paths: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        self.attach_paths(account_id, &paths).await
    }

    /// 上传本地文件作为附件 (从资源管理器拖进写信窗口时也走这里)。目录会被跳过。
    ///
    /// 超过服务器上传上限的文件在本地就拒绝, 不去撞服务器 —— 上传几十 MB
    /// 之后才被告知超限, 等待时间全浪费了。
    pub(super) async fn attach_paths(
        self: &Arc<Self>,
        account_id: &str,
        paths: &[String],
    ) -> AppResult<Vec<UploadedAttachment>> {
        let s = self.route(account_id).await?.syncer()?;
        let limit = i64::try_from(s.max_upload_bytes()).unwrap_or(i64::MAX);
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            let name = base_name(path);
            let p = PathBuf::from(path);
            let read_name = name.clone();
            let data = self
                .blocking(move |_| {
                    let meta = std::fs::metadata(&p).map_err(|err| {
                        tracing::warn!(%err, "stat attachment");
                        AppError::new(2074, format!("read {read_name}"))
                    })?;
                    if meta.is_dir() {
                        return Ok(None);
                    }
                    let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
                    if limit > 0 && size > limit {
                        return Err(AppError::new(
                            2075,
                            format!(
                                "{read_name} is {}, exceeds server limit of {}",
                                human_size(size),
                                human_size(limit)
                            ),
                        ));
                    }
                    std::fs::read(&p).map(Some).map_err(|err| {
                        tracing::warn!(%err, "open attachment");
                        AppError::new(2074, format!("open {read_name}"))
                    })
                })
                .await?;
            let Some(data) = data else { continue };
            let uploaded = s
                .upload_blob(account_id, &attachment_type(path, ""), data)
                .await
                .map_err(AppError::from)?;
            out.push(UploadedAttachment {
                blob_id: uploaded.blob_id,
                kind: attachment_type(path, &uploaded.content_type),
                name,
                size: i64::try_from(uploaded.size).unwrap_or(i64::MAX),
            });
        }
        Ok(out)
    }
}

impl App {
    /// 上传正文里粘贴的图片 (base64), 发信时作为 cid: 引用的内嵌部件随信发出。
    /// data: 地址的图片多数客户端 (Gmail、Outlook) 不显示, 内嵌部件则与 Outlook 自己发出的一样。
    ///
    /// 声明的类型与内容嗅探出的类型都要在 [`INLINE_IMAGE_TYPES`] 里, 部件的类型以嗅探为准
    /// (它会原样写进发出的邮件); 不是这几种图片、base64 坏了的报 2074, 超过服务器上传上限的 2075。
    pub(super) async fn upload_inline_image(
        self: &Arc<Self>,
        account_id: &str,
        name: &str,
        content_type: &str,
        data_base64: &str,
    ) -> AppResult<UploadedAttachment> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let declared = normalize_type(content_type);
        if !INLINE_IMAGE_TYPES.contains(&declared.as_str()) {
            return Err(AppError::new(
                2074,
                format!("unsupported image type {declared:?}"),
            ));
        }
        let data = STANDARD
            .decode(data_base64)
            .map_err(|err| AppError::new(2074, format!("decode image {name}: {err}")))?;
        let kind = crate::imgcache::image_type(&data, "")
            .filter(|t| INLINE_IMAGE_TYPES.contains(t))
            .ok_or_else(|| AppError::new(2074, format!("{name} is not a {declared} image")))?;
        let s = self.route(account_id).await?.syncer()?;
        let limit = i64::try_from(s.max_upload_bytes()).unwrap_or(i64::MAX);
        let size = i64::try_from(data.len()).unwrap_or(i64::MAX);
        if limit > 0 && size > limit {
            return Err(AppError::new(
                2075,
                format!(
                    "{name} is {}, exceeds server limit of {}",
                    human_size(size),
                    human_size(limit)
                ),
            ));
        }
        let uploaded = s
            .upload_blob(account_id, kind, data)
            .await
            .map_err(AppError::from)?;
        Ok(UploadedAttachment {
            blob_id: uploaded.blob_id,
            kind: kind.to_owned(),
            name: name.to_owned(),
            size: i64::try_from(uploaded.size).unwrap_or(i64::MAX),
        })
    }
}

/// 下载 blob 到 `path` (先写 .part 再改名)。
async fn stream_blob_to(
    s: &crate::syncer::Syncer,
    account_id: &str,
    blob_id: &str,
    path: &Path,
) -> AppResult<()> {
    use tokio::io::AsyncWriteExt;

    let mut dl = s.download_blob(account_id, blob_id).await?;
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".part");
    let tmp = PathBuf::from(tmp_name);
    let create_err = |err: std::io::Error| {
        tracing::warn!(%err, "write download");
        AppError::new(2071, "create file")
    };
    let mut f = tokio::fs::File::create(&tmp).await.map_err(create_err)?;
    loop {
        match dl.chunk().await {
            Ok(Some(chunk)) => {
                if let Err(err) = f.write_all(&chunk).await {
                    drop(f);
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(create_err(err));
                }
            }
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "download blob");
                drop(f);
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(AppError::new(2072, "download attachment"));
            }
        }
    }
    if let Err(err) = f.flush().await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(create_err(err));
    }
    drop(f);
    if let Err(err) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(create_err(err));
    }
    Ok(())
}

/// 写 `.part` 再改名。
pub(super) fn write_via_part(path: &Path, data: &[u8]) -> AppResult<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    let fail = |what: &'static str, err: std::io::Error| {
        tracing::warn!(%err, what, "write attachment");
        let _ = std::fs::remove_file(&tmp);
        AppError::new(2071, what)
    };
    let mut f = std::fs::File::create(&tmp).map_err(|err| {
        tracing::warn!(%err, "create attachment file");
        AppError::new(2071, "create file")
    })?;
    if let Err(err) = f.write_all(data) {
        drop(f);
        return Err(fail("write file", err));
    }
    drop(f);
    std::fs::rename(&tmp, path).map_err(|err| fail("finalize file", err))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::compose_testing::{FakeHost, Servers, sign_in_primary};
    use super::*;
    use crate::app::testing::TestApp;

    /// 另存附件: 用户选的位置写入 .eml 的部件; 取消时返回空串; 没有宿主时 2070。
    #[tokio::test]
    async fn save_attachment_writes_where_the_user_chose() {
        let t = TestApp::new();
        let raw = b"From: a@example.com\r\nSubject: s\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/plain; name=n.txt\r\nContent-Disposition: attachment; filename=n.txt\r\n\r\nnotes\r\n--b--\r\n".to_vec();
        let d = t.app.register_eml(raw, "acc".into()).unwrap();
        let blob = d["attachments"][0]["blobId"].clone();
        let args = vec![json!("acc"), blob, json!("a/b:c.txt")];
        let err = t
            .app
            .call("SaveAttachment", args.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, 2070);

        let host = Arc::new(FakeHost::default());
        t.app.set_desktop_host(host.clone());
        assert_eq!(
            t.app.call("SaveAttachment", args.clone()).await.unwrap(),
            json!("")
        );
        let target = t.dir.path().join("saved.txt");
        *host.answer.lock().unwrap() = vec![target.clone()];
        let got = t.app.call("SaveAttachment", args).await.unwrap();
        assert_eq!(got, json!(target.to_string_lossy()));
        assert_eq!(std::fs::read(&target).unwrap(), b"notes");
        assert_eq!(host.titles.lock().unwrap()[0], "保存附件");
    }

    /// 选文件上传: 目录跳过, 超过服务器上限的在本地就拒绝 (2075), 读不到的 2074。
    #[tokio::test]
    async fn add_attachments_uploads_chosen_files() {
        let s = Servers::one().await;
        let t = TestApp::new();
        sign_in_primary(&t, &s.one, "alice@one.test").await;
        let host = Arc::new(FakeHost::default());
        t.app.set_desktop_host(host.clone());
        let file = t.dir.path().join("pic.PNG");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
        *host.answer.lock().unwrap() = vec![file, t.dir.path().to_path_buf()];
        let got = t
            .app
            .call("AddAttachments", vec![json!("a")])
            .await
            .unwrap();
        assert_eq!(got.as_array().unwrap().len(), 1, "{got}");
        assert_eq!(got[0]["type"], "image/png");
        assert_eq!(got[0]["name"], "pic.PNG");
        assert_eq!(got[0]["size"], 8);
        assert!(!got[0]["blobId"].as_str().unwrap().is_empty());
        let missing = t.dir.path().join("missing.bin");
        let err = t
            .app
            .call("AttachPaths", vec![json!("a"), json!([missing])])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2074);
        assert_eq!(
            t.app
                .call("AttachPaths", vec![json!("a"), json!(null)])
                .await
                .unwrap(),
            json!([])
        );
    }

    /// 正文里粘贴的图片上传到发件账号, 发信时作为 cid: 内嵌部件; 只收图片, 坏数据在本地就拒绝
    /// (Go `TestUploadInlineImage`, 另加内容嗅探)。
    #[tokio::test]
    async fn upload_inline_image() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let s = Servers::one().await;
        let t = TestApp::new();
        sign_in_primary(&t, &s.one, "alice@one.test").await;
        let call = |name: &str, kind: &str, data: &str| {
            let args = vec![json!("a"), json!(name), json!(kind), json!(data)];
            let app = t.app.clone();
            async move { app.call("UploadInlineImage", args).await }
        };

        let png = b"\x89PNG\r\n\x1a\nfake image bytes";
        let up = call("image-1.png", "image/PNG; name=x", &STANDARD.encode(png))
            .await
            .unwrap();
        assert_eq!(up["type"], "image/png");
        assert_eq!(up["name"], "image-1.png");
        assert_eq!(up["size"], png.len());
        let blob = up["blobId"].as_str().unwrap();
        assert!(!blob.is_empty());
        let syncer = t.app.route("a").await.unwrap().syncer().unwrap();
        let mut dl = syncer.download_blob("a", blob).await.unwrap();
        let mut got = Vec::new();
        while let Some(chunk) = dl.chunk().await.unwrap() {
            got.extend_from_slice(&chunk);
        }
        assert_eq!(got, png);

        // 部件类型以内容为准: 声明成 jpeg 的 png 照 png 发出。
        let up = call("x.jpg", "image/jpeg", &STANDARD.encode(png))
            .await
            .unwrap();
        assert_eq!(up["type"], "image/png");

        let svg = STANDARD.encode(b"<svg/>");
        let err = call("x.svg", "image/svg+xml", &svg).await.unwrap_err();
        assert_eq!(err.code, 2074, "svg accepted as inline image");
        // 声明是图片、内容不是 (HTML 冒充 png) 也拒绝。
        let html = STANDARD.encode(b"<html><script>x</script>");
        let err = call("x.png", "image/png", &html).await.unwrap_err();
        assert_eq!(err.code, 2074);
        let err = call("x.png", "image/png", "not base64!").await.unwrap_err();
        assert_eq!(err.code, 2074);
        assert!(err.to_string().starts_with("2074"), "{err}");
    }

    #[test]
    fn test_human_size() {
        assert_eq!(human_size(50 << 20), "50.0 MB");
        assert_eq!(human_size((1 << 20) + (1 << 19)), "1.5 MB");
        assert_eq!(human_size(2047), "1 KB");
    }

    #[test]
    fn test_attachment_type() {
        assert_eq!(attachment_type("C:/x/report.PDF", ""), "application/pdf");
        assert_eq!(attachment_type("a.txt", ""), "text/plain");
        assert_eq!(attachment_type("noext", "Image/PNG; x=1"), "image/png");
        assert_eq!(attachment_type("noext", ""), "application/octet-stream");
    }

    #[test]
    fn test_normalize_type_and_ext() {
        assert_eq!(normalize_type(" Text/Plain; charset=utf-8"), "text/plain");
        assert_eq!(file_ext("a/b.tar.gz"), ".gz");
        assert_eq!(file_ext("a.b/c"), "");
        assert_eq!(file_ext(".bashrc"), ".bashrc");
        assert!(
            previewable("image/png") && !previewable("text/html") && !previewable("image/svg+xml")
        );
    }

    #[test]
    fn write_via_part_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        write_via_part(&path, b"data").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"data");
        assert!(!dir.path().join("a.bin.part").exists());
        // 目录不存在: 2071。
        let err = write_via_part(&dir.path().join("missing/a.bin"), b"x").unwrap_err();
        assert_eq!(err.code, 2071);
    }
}
