//! 读一封邮件时向服务器取的东西: 正文、退订头、详情面板的邮件头、原文; 导出与导入 .eml
//! (Go `api_mail.go` 的 `FetchBody`、`prefetch.go` 的 `PrefetchBodies`、`api_mail_extras.go` 的
//! `LoadListHeaders` / `GetHeaderInfo`、`api_mail_actions.go` 的 `ViewSource` / `ExportEmail` / `ImportEmails`)。
//!
//! `eml:` 开头的邮件是本机打开的 .eml 文件 (见 `eml`), 不经邮件服务器。

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::Serialize;
use serde_json::Value;

use super::{App, Args, args::reply, attachment_local::safe_filename, eml, mail_actions::id_list};
use crate::{
    AppError, AppResult,
    shell::{FileDialog, FileFilter},
    store::{EmailDetail, Unsubscribe},
    syncer::{Header, HeaderInfo, parse_header_info},
};

/// 打开邮件时顺带预取的相邻邮件上限; 超过的不是"相邻几封", 不预取。
const PREFETCH_MAX: usize = 20;
const PREFETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// zip 导入的上限, 防止压缩炸弹: 一个几 KB 的 zip 可以展开成几十 GB。
const MAX_ZIP_ENTRIES: usize = 5000;
const MAX_ENTRY_BYTES: u64 = 64 << 20;

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "FetchBody",
    "PrefetchBodies",
    "LoadListHeaders",
    "GetHeaderInfo",
    "ViewSource",
    "ExportEmail",
    "ImportEmails",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "FetchBody" => fetch_body(app, args).await,
        "PrefetchBodies" => prefetch_bodies(app, args).map(|()| Value::Null),
        "LoadListHeaders" => load_list_headers(app, args).await,
        "GetHeaderInfo" => get_header_info(app, args).await,
        "ViewSource" => view_source(app, args).await,
        "ExportEmail" => export_email(app, args).await,
        "ImportEmails" => import_emails(app, args).await,
        _ => return None,
    })
}

/// 拉取并缓存单封邮件的正文, 返回带正文的完整邮件。
async fn fetch_body(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    fetch_body_json(app, &account, &id).await
}

/// `FetchBody`: 拉取并缓存单封邮件的正文, 返回带正文的完整邮件 (AI 取正文也走这里)。
pub(super) async fn fetch_body_json(app: &Arc<App>, account: &str, id: &str) -> AppResult<Value> {
    let (account, id) = (account.to_owned(), id.to_owned());
    if eml::is_eml_id(&id) {
        return app.eml_detail(&id);
    }
    if let Err(err) = fetch_body_from_server(app, &account, &id).await {
        // 重新拉取的是已缓存的正文 (见缓存层的 missing_inline_media) 时, 离线或未登录也照常显示旧正文。
        if let Ok(mut d) = app.cached_email(&account, &id).await
            && (!d.body_text.is_empty() || !d.body_html.is_empty())
        {
            d.body_fetched = true;
            return reply(d);
        }
        return Err(err);
    }
    // 这里返回的就是能拿到的正文: 缓存层还认为缺内嵌图片时 (服务器给的部件与结构树对不上, 或上面的离线回落)
    // 也报已取到, 否则界面一直转圈重拉, 回复与转发也因为"正文没取到"而不动。下次打开仍会再试一次。
    let mut d = app.cached_email(&account, &id).await?;
    d.body_fetched = true;
    reply(d)
}

async fn fetch_body_from_server(app: &Arc<App>, account: &str, id: &str) -> AppResult<()> {
    let s = app.mail_syncer(account).await?;
    // 正文写进已有的那一行; 本机还没有这封信时先把元数据取下来。
    app.ensure_email(account, id).await;
    s.fetch_body(account, id).await?;
    Ok(())
}

/// 预取指定邮件的正文 (打开邮件时由界面传入相邻的几封), 立即返回。
fn prefetch_bodies(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids): (String, _) = (args.get(0)?, id_list(args, 1)?);
    if ids.is_empty() || ids.len() > PREFETCH_MAX {
        return Ok(());
    }
    let app = Arc::clone(app);
    tokio::spawn(async move {
        let (acc, want) = (account.clone(), ids.clone());
        let Ok(cached) = app
            .blocking(move |a| Ok(a.store()?.body_cached(&acc, &want)?))
            .await
        else {
            return;
        };
        let missing: Vec<String> = ids.into_iter().filter(|id| !cached.contains(id)).collect();
        if missing.is_empty() {
            return;
        }
        let Ok(s) = app.mail_syncer(&account).await else {
            return;
        };
        let _ = tokio::time::timeout(PREFETCH_TIMEOUT, s.fetch_bodies(&account, &missing)).await;
    });
    Ok(())
}

/// 补查正文早已缓存、还没有退订信息的邮件。
async fn load_list_headers(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    if eml::is_eml_id(&id) {
        // 文件里的邮件不提供退订, 见 eml_detail。
        return reply(Unsubscribe::default());
    }
    let s = app.mail_syncer(&account).await?;
    reply(s.fetch_list_headers(&account, &id).await?)
}

/// 阅读栏「显示详情」要的邮件头信息: 发件认证、垃圾评分、投递地址等。
async fn get_header_info(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    if eml::is_eml_id(&id) {
        return reply(app.eml_header_info(&id)?);
    }
    let s = app.mail_syncer(&account).await?;
    reply(s.fetch_header_info(&account, &id).await?)
}

/// 邮件原文, 供"查看源码"显示。
async fn view_source(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    let raw = app.raw_message(&account, &id).await?;
    reply(String::from_utf8_lossy(&raw))
}

/// 把邮件原文保存为 .eml, 返回保存的路径; 用户取消时返回空串。
async fn export_email(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    let subject = app.email_subject(&account, &id).await?;
    let host = app.desktop_host().ok_or_else(save_dialog_failed)?;
    let dialog = FileDialog {
        title: app.t("导出邮件", &[]),
        default_filename: format!("{}.eml", safe_filename(&subject)),
        filters: vec![FileFilter {
            name: app.t("邮件 (*.eml)", &[]),
            pattern: "*.eml".into(),
        }],
    };
    let Some(path) = host.save_file_dialog(dialog).await.map_err(|err| {
        tracing::warn!(error = %err, "export email dialog");
        save_dialog_failed()
    })?
    else {
        return reply("");
    };
    let raw = app.raw_message(&account, &id).await?;
    write_private(&path, &raw)?;
    reply(path.to_string_lossy())
}

fn save_dialog_failed() -> AppError {
    AppError::new(2036, "open save dialog failed")
}

/// 写导出的文件。邮件原文可能含隐私, 在类 Unix 系统上只给自己读写 (同 Go 的 0600)。
fn write_private(path: &Path, data: &[u8]) -> AppResult<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let write = || -> std::io::Result<()> {
        let mut f = opts.open(path)?;
        std::io::Write::write_all(&mut f, data)
    };
    write().map_err(|err| {
        tracing::warn!(error = %err, "write exported email");
        AppError::new(2037, "write file failed")
    })
}

/// 一次导入的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportResult {
    imported: u64,
    failed: u64,
    first_error: String,
}

impl ImportResult {
    fn fail(&mut self, err: &AppError) {
        self.failed += 1;
        if self.first_error.is_empty() {
            self.first_error = err.to_string();
        }
    }
}

/// 选择 .eml 或装着 .eml 的 .zip 导入到指定邮箱, 返回成功导入的封数。
///
/// 单封失败不中断整批: 一个几百封的归档包里夹着一两封格式损坏的邮件很常见,
/// 为此放弃整批只会逼用户手工拆包。失败数随结果一并返回。
async fn import_emails(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, mailbox): (String, String) = (args.get(0)?, args.get(1)?);
    app.mail_syncer(&account).await?;
    if mailbox.is_empty() {
        return Err(AppError::new(2038, "no target mailbox selected"));
    }
    let open_failed = || AppError::new(2039, "open file dialog failed");
    let host = app.desktop_host().ok_or_else(open_failed)?;
    let dialog = FileDialog {
        title: app.t("导入邮件", &[]),
        default_filename: String::new(),
        filters: vec![FileFilter {
            name: app.t("邮件或压缩包 (*.eml, *.zip)", &[]),
            pattern: "*.eml;*.zip".into(),
        }],
    };
    let paths = host.open_files_dialog(dialog).await.map_err(|err| {
        tracing::warn!(error = %err, "import emails dialog");
        open_failed()
    })?;
    reply(app.import_paths(&account, &mailbox, paths).await?)
}

impl App {
    /// 把这些文件 (.eml 或 .zip) 里的邮件导入到文件夹。
    async fn import_paths(
        &self,
        account: &str,
        mailbox: &str,
        paths: Vec<PathBuf>,
    ) -> AppResult<ImportResult> {
        let s = self.mail_syncer(account).await?;
        let mut res = ImportResult::default();
        for path in paths {
            let is_zip = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            // 读文件放在阻塞线程上, 经通道一封一封交过来: 不把整个 zip 展开进内存。
            let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
            let reader = tokio::task::spawn_blocking(move || {
                if is_zip {
                    for_each_zip_message(&path, |raw| {
                        let _ = tx.blocking_send(raw);
                    })
                } else {
                    let raw = read_limited(&path, MAX_ENTRY_BYTES)?;
                    let _ = tx.blocking_send(raw);
                    Ok(())
                }
            });
            while let Some(raw) = rx.recv().await {
                match s.import_message(account, mailbox, raw, None).await {
                    Ok(()) => res.imported += 1,
                    Err(err) => res.fail(&AppError::from(err)),
                }
            }
            match reader.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => res.fail(&err),
                Err(_) => res.fail(&AppError::new(2042, "read file failed")),
            }
        }
        if res.imported > 0
            && let Err(err) = s.sync_account(account).await
        {
            tracing::warn!(account, error = %err, "sync after import");
        }
        Ok(res)
    }

    /// 缓存里的一封邮件 (带验证码)。
    async fn cached_email(self: &Arc<Self>, account: &str, id: &str) -> AppResult<EmailDetail> {
        let (account, id) = (account.to_owned(), id.to_owned());
        self.blocking(move |a| {
            // 验证码由缓存层读出时填好。
            Ok(a.store()?.email(&account, &id)?)
        })
        .await
    }

    /// 邮件的主题: .eml 从内存取, 其余从缓存库取 (Go 的 `emailDetail`)。
    async fn email_subject(self: &Arc<Self>, account: &str, id: &str) -> AppResult<String> {
        if eml::is_eml_id(id) {
            let d = self.eml_detail(id)?;
            return Ok(d["subject"].as_str().unwrap_or_default().to_owned());
        }
        let (account, id) = (account.to_owned(), id.to_owned());
        self.blocking(move |a| Ok(a.store()?.email(&account, &id)?.summary.subject))
            .await
    }

    /// 邮件原文: .eml 从内存取, 其余按缓存里的 blob id 从服务器下载 (上限 64MB)。
    pub(super) async fn raw_message(
        self: &Arc<Self>,
        account: &str,
        id: &str,
    ) -> AppResult<Vec<u8>> {
        if eml::is_eml_id(id) {
            return self.eml_blob(id);
        }
        let s = self.mail_syncer(account).await?;
        let blob = {
            let (account, id) = (account.to_owned(), id.to_owned());
            self.blocking(move |a| Ok(a.store()?.email(&account, &id)?.blob_id))
                .await?
        };
        Ok(s.raw_message(account, &blob).await?)
    }

    /// 打开着的 .eml 的详情面板: 邮件头在本机解析, 发送时间取 Date 头。
    fn eml_header_info(&self, id: &str) -> AppResult<HeaderInfo> {
        let raw = self.eml_blob(id)?;
        let msg = crate::emlfile::parse(&raw, &NoHtml)?;
        let headers: Vec<Header> = msg
            .headers
            .iter()
            .map(|h| Header {
                name: h.name.clone(),
                value: h.value.clone(),
            })
            .collect();
        let mut info = parse_header_info(&headers);
        if let Some(t) = msg.date {
            info.sent_at = Some(crate::go_time::rfc3339(
                &t.to_zoned_datetime(jiff::tz::TimeZone::system()),
            ));
        }
        Ok(info)
    }
}

/// 只要邮件头时不用转换正文。
struct NoHtml;

impl crate::emlfile::HtmlToText for NoHtml {
    fn convert(&self, _html: &str) -> String {
        String::new()
    }
}

/// 逐封读 zip 里的 .eml 交给 `f`。不信任 zip 头里声明的解压后大小, 以实际读出的字节数为准;
/// 单封读不了或超过 64MB 的跳过, 超过 5000 封报 2041 (前 5000 封已交出)。
fn for_each_zip_message(path: &Path, mut f: impl FnMut(Vec<u8>)) -> AppResult<()> {
    let open_failed = |err: &dyn std::fmt::Display| {
        tracing::warn!(error = %err, "open zip");
        AppError::new(2040, "open zip failed")
    };
    let file = std::fs::File::open(path).map_err(|e| open_failed(&e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| open_failed(&e))?;
    let mut count = 0;
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index(i) else {
            continue;
        };
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let is_eml = Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("eml"));
        if entry.is_dir() || !is_eml {
            continue;
        }
        count += 1;
        if count > MAX_ZIP_ENTRIES {
            return Err(AppError::new(
                2041,
                format!("zip contains more than {MAX_ZIP_ENTRIES} messages"),
            ));
        }
        let mut raw = Vec::new();
        let read = entry.take(MAX_ENTRY_BYTES + 1).read_to_end(&mut raw);
        if read.is_err() || raw.len() as u64 > MAX_ENTRY_BYTES {
            continue;
        }
        f(raw);
    }
    Ok(())
}

/// 读整个文件, 超过 `limit` 报 2043。
fn read_limited(path: &Path, limit: u64) -> AppResult<Vec<u8>> {
    let failed = |err: std::io::Error| {
        tracing::warn!(error = %err, "read file to import");
        AppError::new(2042, "read file failed")
    };
    let file = std::fs::File::open(path).map_err(failed)?;
    let mut raw = Vec::new();
    file.take(limit + 1).read_to_end(&mut raw).map_err(failed)?;
    if raw.len() as u64 > limit {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(AppError::new(
            2043,
            format!("{name} exceeds {} MB", limit >> 20),
        ));
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;
    use crate::{app::mail_testing::MailServer, jmaptest};

    #[test]
    fn safe_filename_cases() {
        assert_eq!(safe_filename("  "), "email");
        assert_eq!(safe_filename("Re: 合同/报价?"), "Re_ 合同_报价_");
        assert_eq!(safe_filename("end. . "), "end");
        assert_eq!(safe_filename(&"字".repeat(100)).chars().count(), 80);
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn zip_reader_takes_only_eml_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        write_zip(
            &path,
            &[
                ("one.eml", b"Subject: 1\r\n\r\nx"),
                ("note.txt", b"skip"),
                ("sub/TWO.EML", b"Subject: 2\r\n\r\ny"),
            ],
        );
        let mut got = Vec::new();
        for_each_zip_message(&path, |raw| got.push(raw)).unwrap();
        assert_eq!(got.len(), 2);
        let bad = dir.path().join("bad.zip");
        std::fs::write(&bad, b"not a zip").unwrap();
        assert_eq!(for_each_zip_message(&bad, |_| {}).unwrap_err().code, 2040);

        let big = dir.path().join("big.eml");
        std::fs::write(&big, vec![b'a'; 2 << 20]).unwrap();
        let err = read_limited(&big, 1 << 20).unwrap_err();
        assert_eq!(err.to_string(), "2043 big.eml exceeds 1 MB");
        assert_eq!(
            read_limited(&dir.path().join("none"), 10).unwrap_err().code,
            2042
        );
    }

    #[tokio::test]
    async fn import_view_source_and_headers() {
        let m = MailServer::start().await;
        m.sync().await;
        let dir = tempfile::tempdir().unwrap();
        let eml = dir.path().join("one.eml");
        let raw = b"From: Bob <bob@example.test>\r\nTo: me@example.test\r\nSubject: imported\r\nDate: Mon, 2 Mar 2026 10:00:00 +0000\r\nAuthentication-Results: mx.example.test; spf=pass smtp.mailfrom=bob@example.test\r\n\r\nhello\r\n";
        std::fs::write(&eml, raw).unwrap();
        let zip = dir.path().join("pack.zip");
        write_zip(&zip, &[("a.eml", raw), ("b.eml", raw)]);
        let res =
            m.t.app
                .import_paths(
                    "a",
                    "archive",
                    vec![eml, zip, dir.path().join("missing.eml")],
                )
                .await
                .unwrap();
        assert_eq!(
            serde_json::to_value(&res).unwrap(),
            json!({"imported": 3, "failed": 1, "firstError": "2042 read file failed"})
        );
        assert_eq!(m.srv.calls_to("Email/import").len(), 3);
        let local =
            m.t.app
                .call(
                    "ListEmails",
                    vec![json!("a"), json!("archive"), json!(10), json!(0)],
                )
                .await
                .unwrap();
        let id = local[0]["id"].as_str().unwrap().to_owned();

        let src =
            m.t.app
                .call("ViewSource", vec![json!("a"), json!(id)])
                .await
                .unwrap();
        // 假服务器按自己存的字段重新拼原文。
        assert!(
            src.as_str().unwrap().contains("Subject: (imported)"),
            "{src}"
        );
        let info =
            m.t.app
                .call("GetHeaderInfo", vec![json!("a"), json!(id)])
                .await
                .unwrap();
        assert!(info.get("authServer").is_some() && info.get("spamVerdict").is_some());

        // 没有桌面壳时对话框打不开。
        let err =
            m.t.app
                .call("ImportEmails", vec![json!("a"), json!("archive")])
                .await
                .unwrap_err();
        assert_eq!(err.code, 2039);
        let err =
            m.t.app
                .call("ImportEmails", vec![json!("a"), json!("")])
                .await
                .unwrap_err();
        assert_eq!(err.code, 2038);
        let err =
            m.t.app
                .call("ExportEmail", vec![json!("a"), json!(id)])
                .await
                .unwrap_err();
        assert_eq!(err.code, 2036);
    }

    #[tokio::test]
    async fn fetch_body_and_list_headers() {
        let m = MailServer::start().await;
        let id = m.acc.add_email(jmaptest::Email {
            subject: "body".into(),
            body: "the text".into(),
            ..Default::default()
        });
        // 不先同步: FetchBody 先按 id 取元数据。
        let d =
            m.t.app
                .call("FetchBody", vec![json!("a"), json!(id)])
                .await
                .unwrap();
        assert_eq!(d["bodyFetched"], json!(true));
        assert!(d["bodyText"].as_str().unwrap().contains("the text"), "{d}");
        let u =
            m.t.app
                .call("LoadListHeaders", vec![json!("a"), json!(id)])
                .await
                .unwrap();
        assert_eq!(
            u,
            json!({"http": "", "mailto": "", "oneClick": false, "receiptTo": ""})
        );
        assert_eq!(
            m.t.app
                .call("PrefetchBodies", vec![json!("a"), json!([id])])
                .await,
            Ok(json!(null))
        );
    }

    #[tokio::test]
    async fn eml_branch_needs_no_server() {
        let t = crate::app::testing::TestApp::new();
        let raw = b"From: Bob <bob@example.test>\r\nSubject: file\r\nDate: Mon, 2 Mar 2026 10:00:00 +0000\r\nX-Spam-Status: Yes, score=7.1\r\n\r\nbody\r\n".to_vec();
        let d = t.app.register_eml(raw, String::new()).unwrap();
        let id = d["id"].as_str().unwrap().to_owned();
        let u = t
            .app
            .call("LoadListHeaders", vec![json!(""), json!(id)])
            .await
            .unwrap();
        assert_eq!(u["oneClick"], json!(false));
        let info = t
            .app
            .call("GetHeaderInfo", vec![json!(""), json!(id)])
            .await
            .unwrap();
        assert_eq!(info["spamVerdict"], json!("spam"));
        assert!(info["sentAt"].as_str().unwrap().starts_with("2026-03-02"));
        let src = t
            .app
            .call("ViewSource", vec![json!(""), json!(id)])
            .await
            .unwrap();
        assert!(src.as_str().unwrap().contains("Subject: file"));
        let body = t
            .app
            .call("FetchBody", vec![json!(""), json!(id)])
            .await
            .unwrap();
        assert_eq!(body["subject"], json!("file"));
    }
}
