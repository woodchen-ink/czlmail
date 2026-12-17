//! 读一封邮件时向服务器取的东西: 正文、退订头、详情面板的邮件头、原文; 导出与导入 .eml
//! (Go `api_mail.go` 的 `FetchBody`、`prefetch.go` 的 `PrefetchBodies`、`api_mail_extras.go` 的
//! `LoadListHeaders` / `GetHeaderInfo`、`api_mail_actions.go` 的 `ViewSource` / `ExportEmail` / `ImportEmails`)。
//!
//! `eml:` 开头的邮件是本机打开的 .eml 文件 (见 `eml`), 不经邮件服务器。

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};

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
const MAX_ZIP_ENTRIES: usize = 200_000;
const MAX_ENTRY_BYTES: u64 = 64 << 20;

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "FetchBody",
    "PrefetchBodies",
    "LoadListHeaders",
    "GetHeaderInfo",
    "ViewSource",
    "ExportEmail",
    "ExportEmails",
    "ExportMailbox",
    "ExportMailboxes",
    "CancelExport",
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
        "ExportEmails" => export_emails(app, args).await,
        "ExportMailbox" => export_mailbox(app, args).await,
        "ExportMailboxes" => export_mailboxes(app, args).await,
        "CancelExport" => {
            EXPORT_GENERATION.fetch_add(1, Ordering::AcqRel);
            Ok(Value::Null)
        }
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

/// 导出几封或整个文件夹的结果。path 为空表示用户取消了保存对话框。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportResult {
    path: String,
    exported: u64,
    failed: u64,
    first_error: String,
    /// 用户中途取消了 (`CancelExport`): 写了一半的压缩包已删掉, path 为空。
    cancelled: bool,
}

/// 导出进度事件, 负载是 (已处理的封数, 总封数); 处理包括下载失败跳过的。
pub(super) const EVENT_EXPORT_PROGRESS: &str = "mail:export-progress";

/// 每处理这么多封报一次进度 (第一封与最后一封总会报)。
const EXPORT_PROGRESS_EVERY: u64 = 20;

/// 取消导出的代次: 每次 `CancelExport` 加一, 进行中的导出发现代次变了就停下。
/// 界面同一时刻只让一个导出在跑, 所以不区分是哪一个。
static EXPORT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 导出时同时在下载的原文封数: 逐封下载一个大文件夹太慢, 全部并发又会把服务器打满。
const EXPORT_PARALLEL: usize = 4;

/// 要放进压缩包的一封邮件。
struct ExportItem {
    account: String,
    /// 压缩包里的子文件夹, 空串放在根下 (统一视图一次导出几个账号的同类文件夹时按账号分开)。
    dir: String,
    /// 列表里的邮件按 id 取 (也可能是打开着的 .eml), 整个文件夹导出时已经拿到了 blob id。
    source: ExportSource,
    subject: String,
    received_at: Option<jiff::Timestamp>,
}

enum ExportSource {
    Email(String),
    Blob(String),
}

/// 把选中的几封邮件 (「账号/id」键, 统一视图里可能跨账号) 存成一个 .zip, 每封一个 .eml;
/// name 是建议的文件名 (不含扩展名)。导入 .zip 读的正是这种包。
async fn export_emails(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (keys, name): (Vec<String>, String) = (id_list(args, 0)?, args.get(1)?);
    let Some(path) = app.export_zip_dialog(&name).await? else {
        return reply(ExportResult::default());
    };
    let mut items = Vec::with_capacity(keys.len());
    for key in keys {
        let (account, id) = key.split_once('/').unwrap_or(("", key.as_str()));
        let (account, id) = (account.to_owned(), id.to_owned());
        let (subject, received_at) = if eml::is_eml_id(&id) {
            (
                app.email_subject(&account, &id).await.unwrap_or_default(),
                None,
            )
        } else {
            let (acc, eid) = (account.clone(), id.clone());
            match app
                .blocking(move |a| Ok(a.store()?.email(&acc, &eid)?.summary))
                .await
            {
                Ok(s) => (s.subject, Some(s.received_at)),
                Err(_) => (String::new(), None),
            }
        };
        items.push(ExportItem {
            account,
            dir: String::new(),
            source: ExportSource::Email(id),
            subject,
            received_at,
        });
    }
    reply(app.write_export_zip(path, items).await?)
}

/// 把文件夹在服务端的全部邮件存成一个 .zip (不只是本地缓存里的那一段); name 是文件夹的显示名。
async fn export_mailbox(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, mailbox, name): (String, String, String) =
        (args.get(0)?, args.get(1)?, args.get(2)?);
    // 未登录的账号先报错, 不弹保存对话框。
    app.mail_syncer(&account).await?;
    if mailbox.is_empty() {
        return Err(AppError::new(2038, "no mailbox selected"));
    }
    let Some(path) = app.export_zip_dialog(&name).await? else {
        return reply(ExportResult::default());
    };
    let items = app.mailbox_items(&account, &mailbox, "").await?;
    reply(app.write_export_zip(path, items).await?)
}

/// 统一视图里一类文件夹 (如各账号的收件箱) 一起存成一个 .zip: keys 是「账号/文件夹 id」,
/// dirs 是对应的子文件夹名 (账号的显示名), name 是建议的文件名。
async fn export_mailboxes(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (keys, dirs, name): (Vec<String>, Vec<String>, String) =
        (id_list(args, 0)?, id_list(args, 1)?, args.get(2)?);
    let boxes: Vec<(String, String, String)> = keys
        .iter()
        .enumerate()
        .filter_map(|(i, key)| {
            let (acc, mailbox) = key.split_once('/')?;
            let dir = dirs.get(i).map(|d| safe_filename(d)).unwrap_or_default();
            Some((acc.to_owned(), mailbox.to_owned(), dir))
        })
        .collect();
    if boxes.is_empty() {
        return Err(AppError::new(2038, "no mailbox selected"));
    }
    for (acc, _, _) in &boxes {
        app.mail_syncer(acc).await?;
    }
    let Some(path) = app.export_zip_dialog(&name).await? else {
        return reply(ExportResult::default());
    };
    let mut items = Vec::new();
    for (acc, mailbox, dir) in &boxes {
        items.extend(app.mailbox_items(acc, mailbox, dir).await?);
    }
    reply(app.write_export_zip(path, items).await?)
}

impl App {
    /// 文件夹在服务端的全部邮件, 作为导出的条目放进压缩包的 dir 子文件夹。
    async fn mailbox_items(
        self: &Arc<Self>,
        account: &str,
        mailbox: &str,
        dir: &str,
    ) -> AppResult<Vec<ExportItem>> {
        let s = self.mail_syncer(account).await?;
        let refs = s.mailbox_message_refs(account, mailbox).await?;
        Ok(refs
            .into_iter()
            .map(|m| ExportItem {
                account: account.to_owned(),
                dir: dir.to_owned(),
                source: ExportSource::Blob(m.blob_id),
                subject: m.subject,
                received_at: m.received_at,
            })
            .collect())
    }

    /// 选 .zip 的保存位置; 用户取消时为 None。
    async fn export_zip_dialog(self: &Arc<Self>, name: &str) -> AppResult<Option<PathBuf>> {
        let host = self.desktop_host().ok_or_else(save_dialog_failed)?;
        let dialog = FileDialog {
            title: self.t("将邮件导出为 .zip", &[]),
            default_filename: format!("{}.zip", safe_filename(name)),
            filters: vec![FileFilter {
                name: self.t("压缩包 (*.zip)", &[]),
                pattern: "*.zip".into(),
            }],
        };
        host.save_file_dialog(dialog).await.map_err(|err| {
            tracing::warn!(error = %err, "export emails dialog");
            save_dialog_failed()
        })
    }

    /// 逐封下载原文写进 path 处的 .zip。下载失败的跳过并计数, 写文件失败报 2037。
    /// 一封都没导出时不留下空的压缩包。
    async fn write_export_zip(
        self: &Arc<Self>,
        path: PathBuf,
        items: Vec<ExportItem>,
    ) -> AppResult<ExportResult> {
        let mut res = ExportResult {
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        // 写文件放在阻塞线程上, 原文经通道一封一封交过去, 不把整个文件夹攒在内存里。
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, Vec<u8>, zip::DateTime)>(2);
        let target = path.clone();
        let writer = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
            let mut zip: Option<zip::ZipWriter<std::fs::File>> = None;
            let mut n = 0;
            while let Some((name, raw, time)) = rx.blocking_recv() {
                let w = match zip {
                    Some(ref mut w) => w,
                    None => zip.insert(zip::ZipWriter::new(create_private(&target)?)),
                };
                w.start_file(
                    name,
                    zip::write::SimpleFileOptions::default().last_modified_time(time),
                )
                .map_err(std::io::Error::other)?;
                std::io::Write::write_all(w, &raw)?;
                n += 1;
            }
            if let Some(w) = zip {
                w.finish().map_err(std::io::Error::other)?;
            }
            Ok(n)
        });

        let mut names = ZipNames::default();
        let mut pending = std::collections::VecDeque::new();
        let generation = EXPORT_GENERATION.load(Ordering::Acquire);
        let total = items.len() as u64;
        let mut done = 0_u64;
        let mut items = items.into_iter();
        loop {
            if EXPORT_GENERATION.load(Ordering::Acquire) != generation {
                res.cancelled = true;
                break;
            }
            while pending.len() < EXPORT_PARALLEL
                && let Some(item) = items.next()
            {
                let app = Arc::clone(self);
                let ExportItem {
                    account,
                    dir,
                    source,
                    subject,
                    received_at,
                } = item;
                let job = tokio::spawn(async move {
                    match source {
                        ExportSource::Email(id) => app.raw_message(&account, &id).await,
                        ExportSource::Blob(blob) => {
                            let s = app.mail_syncer(&account).await?;
                            Ok(s.raw_message(&account, &blob).await?)
                        }
                    }
                });
                pending.push_back((job, dir, subject, received_at));
            }
            let Some((job, dir, subject, received_at)) = pending.pop_front() else {
                break;
            };
            done += 1;
            if done == 1 || done == total || done.is_multiple_of(EXPORT_PROGRESS_EVERY) {
                self.emit(EVENT_EXPORT_PROGRESS, vec![json!(done), json!(total)]);
            }
            let raw = match job.await {
                Ok(Ok(raw)) => raw,
                Ok(Err(err)) => {
                    res.fail(&err);
                    continue;
                }
                Err(_) => {
                    res.fail(&AppError::new(2037, "export task failed"));
                    continue;
                }
            };
            let name = names.next(&dir, &subject, received_at);
            if tx.send((name, raw, zip_time(received_at))).await.is_err() {
                // 写文件的线程已经出错退出, 错误在下面取。
                break;
            }
        }
        drop(tx);
        // 取消后还在下载的几封不用等。
        for (job, ..) in pending {
            job.abort();
        }
        match writer.await {
            Ok(Ok(n)) => res.exported = n,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "write exported zip");
                return Err(AppError::new(2037, "write file failed"));
            }
            Err(_) => return Err(AppError::new(2037, "write file failed")),
        }
        if res.cancelled {
            // 写了一半的包没有用, 不留在用户选的位置。
            let _ = std::fs::remove_file(&path);
            res.exported = 0;
        }
        if res.exported == 0 {
            res.path.clear();
        }
        Ok(res)
    }
}

impl ExportResult {
    fn fail(&mut self, err: &AppError) {
        self.failed += 1;
        if self.first_error.is_empty() {
            self.first_error = err.to_string();
        }
    }
}

/// 压缩包里的文件名: "2026-12-16 1008 主题.eml", 按收件时间 (本地时区) 排序即是时间顺序;
/// 同名的加 " (2)"、" (3)" (Windows 不分大小写, 比较时也不分); dir 不空时放在这个子文件夹里。
#[derive(Default)]
struct ZipNames {
    used: std::collections::HashSet<String>,
}

impl ZipNames {
    fn next(&mut self, dir: &str, subject: &str, received_at: Option<jiff::Timestamp>) -> String {
        let stem = match received_at {
            Some(t) => format!(
                "{} {}",
                t.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H%M"),
                safe_filename(subject)
            ),
            None => safe_filename(subject),
        };
        let stem = if dir.is_empty() {
            stem
        } else {
            format!("{dir}/{stem}")
        };
        let mut name = format!("{stem}.eml");
        let mut i = 2;
        while !self.used.insert(name.to_lowercase()) {
            name = format!("{stem} ({i}).eml");
            i += 1;
        }
        name
    }
}

/// zip 里记的修改时间取收件时间 (本地时区, zip 只能表示 1980–2107 年), 解压后的文件按它排序。
fn zip_time(received_at: Option<jiff::Timestamp>) -> zip::DateTime {
    received_at
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
        .and_then(|z| {
            zip::DateTime::from_date_and_time(
                u16::try_from(z.year()).ok()?,
                u8::try_from(z.month()).ok()?,
                u8::try_from(z.day()).ok()?,
                u8::try_from(z.hour()).ok()?,
                u8::try_from(z.minute()).ok()?,
                u8::try_from(z.second()).ok()?,
            )
            .ok()
        })
        .unwrap_or_default()
}

fn save_dialog_failed() -> AppError {
    AppError::new(2036, "open save dialog failed")
}

/// 写导出的文件。邮件原文可能含隐私, 在类 Unix 系统上只给自己读写 (同 Go 的 0600)。
fn write_private(path: &Path, data: &[u8]) -> AppResult<()> {
    let write = || -> std::io::Result<()> {
        let mut f = create_private(path)?;
        std::io::Write::write_all(&mut f, data)
    };
    write().map_err(|err| {
        tracing::warn!(error = %err, "write exported email");
        AppError::new(2037, "write file failed")
    })
}

/// 新建 (或清空) 要写导出内容的文件, 类 Unix 系统上只给自己读写。
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(path)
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

    #[test]
    fn zip_names_are_unique_and_dated() {
        let mut n = ZipNames::default();
        let t: jiff::Timestamp = "2026-03-02T10:05:00Z".parse().unwrap();
        let first = n.next("", "Re: nabídka/ceník", Some(t));
        assert!(first.ends_with(" Re_ nabídka_ceník.eml"), "{first}");
        assert!(first.starts_with("2026-03-0"), "{first}");
        let second = n.next("", "RE: NABÍDKA/CENÍK", Some(t));
        assert!(second.ends_with(" (2).eml"), "{second}");
        assert_eq!(n.next("", "", None), "email.eml");
        assert_eq!(n.next("", "", None), "email (2).eml");
        assert_eq!(n.next("", "", None), "email (3).eml");
        assert_eq!(n.next("martin", "", None), "martin/email.eml");
        assert_eq!(zip_time(None), zip::DateTime::default());
        let old: jiff::Timestamp = "1970-01-02T00:00:00Z".parse().unwrap();
        assert_eq!(zip_time(Some(old)), zip::DateTime::default());
        assert_eq!(zip_time(Some(t)).year(), 2026);
    }

    #[tokio::test]
    async fn export_selection_and_whole_mailbox_to_zip() {
        let m = MailServer::start().await;
        let t0: jiff::Timestamp = "2026-03-02T10:00:00Z".parse().unwrap();
        let add = |subject: &str, mailbox: &str, minutes: i64| {
            m.acc.add_email(jmaptest::Email {
                subject: subject.into(),
                mailbox: mailbox.into(),
                received_at: Some(t0 + jiff::SignedDuration::from_mins(minutes)),
                body: format!("{subject} body"),
                ..Default::default()
            })
        };
        let newest = add("Other", "archive", 60);
        let a = add("Same", "archive", 0);
        add("Same", "archive", 0);
        add("Inbox only", "inbox", 0);
        m.sync().await;

        // 整个文件夹: 服务端的全部邮件, 从旧到新。
        let refs = m.syncer.mailbox_message_refs("a", "archive").await.unwrap();
        let subjects: Vec<&str> = refs.iter().map(|r| r.subject.as_str()).collect();
        assert_eq!(subjects, ["Same", "Same", "Other"]);
        assert_eq!(refs[2].id, newest);
        assert!(
            refs.iter()
                .all(|r| !r.blob_id.is_empty() && r.received_at.is_some())
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.zip");
        let items = refs
            .into_iter()
            .map(|r| ExportItem {
                account: "a".into(),
                dir: String::new(),
                source: ExportSource::Blob(r.blob_id),
                subject: r.subject,
                received_at: r.received_at,
            })
            .collect();
        let res = m.t.app.write_export_zip(path.clone(), items).await.unwrap();
        assert_eq!((res.exported, res.failed), (3, 0));
        assert_eq!(res.path, path.to_string_lossy());
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        names.sort();
        // 同一分钟、同一主题的第二封加 " (2)"。时间按本机时区写, 期望值也按本机时区算。
        let hm = |minutes: i64| {
            (t0 + jiff::SignedDuration::from_mins(minutes))
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H%M")
                .to_string()
        };
        assert!(
            names[0].ends_with(&format!(" {} Same (2).eml", hm(0))),
            "{names:?}"
        );
        assert!(
            names[1].ends_with(&format!(" {} Same.eml", hm(0))),
            "{names:?}"
        );
        assert!(
            names[2].ends_with(&format!(" {} Other.eml", hm(60))),
            "{names:?}"
        );
        // 导出的包可以原样再导入。
        let mut raws = Vec::new();
        for_each_zip_message(&path, |raw| raws.push(raw)).unwrap();
        assert_eq!(raws.len(), 3);
        assert!(String::from_utf8_lossy(&raws[0]).contains("Same"));

        // 选中的几封: 找不到的跳过并计数。
        let sel = dir.path().join("sel.zip");
        let items = vec![
            ExportItem {
                account: "a".into(),
                dir: String::new(),
                source: ExportSource::Email(a),
                subject: "Same".into(),
                received_at: None,
            },
            ExportItem {
                account: "a".into(),
                dir: String::new(),
                source: ExportSource::Email("missing".into()),
                subject: "x".into(),
                received_at: None,
            },
        ];
        let res = m.t.app.write_export_zip(sel.clone(), items).await.unwrap();
        assert_eq!((res.exported, res.failed), (1, 1));
        assert!(!res.first_error.is_empty());

        // 一封都没导出时不留空包。
        let none = dir.path().join("none.zip");
        let items = vec![ExportItem {
            account: "a".into(),
            dir: String::new(),
            source: ExportSource::Email("missing".into()),
            subject: String::new(),
            received_at: None,
        }];
        let res = m.t.app.write_export_zip(none.clone(), items).await.unwrap();
        assert_eq!((res.exported, res.failed, res.path.as_str()), (0, 1, ""));
        assert!(!none.exists());

        // 进度: 第一封与最后一封都报过, 负载是 (已处理, 总数)。
        let progress = m.t.events.payloads(EVENT_EXPORT_PROGRESS);
        assert!(progress.contains(&vec![json!(1), json!(3)]), "{progress:?}");
        assert!(progress.contains(&vec![json!(3), json!(3)]), "{progress:?}");

        // 中途取消: 写了一半的包删掉, 结果里标出来。取消发生在导出开始之后才算数, 之前的不影响下一次。
        m.t.app.call("CancelExport", vec![]).await.unwrap();
        let refs = m.syncer.mailbox_message_refs("a", "archive").await.unwrap();
        let cancel_items = |n: usize| -> Vec<ExportItem> {
            refs.iter()
                .cycle()
                .take(n)
                .map(|r| ExportItem {
                    account: "a".into(),
                    dir: String::new(),
                    source: ExportSource::Blob(r.blob_id.clone()),
                    subject: r.subject.clone(),
                    received_at: r.received_at,
                })
                .collect()
        };
        let kept = dir.path().join("kept.zip");
        let res =
            m.t.app
                .write_export_zip(kept.clone(), cancel_items(3))
                .await
                .unwrap();
        assert_eq!((res.exported, res.cancelled), (3, false));
        let cancelled = dir.path().join("cancelled.zip");
        let app = Arc::clone(&m.t.app);
        let (target, items) = (cancelled.clone(), cancel_items(2000));
        let running = tokio::spawn(async move { app.write_export_zip(target, items).await });
        // 等它真的开始 (报出第一封的进度) 再取消。
        while !m
            .t
            .events
            .payloads(EVENT_EXPORT_PROGRESS)
            .contains(&vec![json!(1), json!(2000)])
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        m.t.app.call("CancelExport", vec![]).await.unwrap();
        let res = running.await.unwrap().unwrap();
        assert!(res.cancelled, "{res:?}");
        assert_eq!((res.exported, res.path.as_str()), (0, ""));
        assert!(!cancelled.exists());

        // 没有桌面壳时保存对话框打不开。
        let err =
            m.t.app
                .call("ExportEmails", vec![json!(["a/x", "a/y"]), json!("n")])
                .await
                .unwrap_err();
        assert_eq!(err.code, 2036);
        let err =
            m.t.app
                .call(
                    "ExportMailbox",
                    vec![json!("a"), json!("archive"), json!("Archiv")],
                )
                .await
                .unwrap_err();
        assert_eq!(err.code, 2036);
        let err =
            m.t.app
                .call("ExportMailbox", vec![json!("a"), json!(""), json!("")])
                .await
                .unwrap_err();
        assert_eq!(err.code, 2038);
        let err =
            m.t.app
                .call(
                    "ExportMailboxes",
                    vec![
                        json!(["a/archive", "a/inbox"]),
                        json!(["Martin", "Martin 2"]),
                        json!("Příchozí"),
                    ],
                )
                .await
                .unwrap_err();
        assert_eq!(err.code, 2036);
        let err =
            m.t.app
                .call("ExportMailboxes", vec![json!([]), json!([]), json!("x")])
                .await
                .unwrap_err();
        assert_eq!(err.code, 2038);

        // 统一视图: 各账号的文件夹进各自的子文件夹。
        let mut items =
            m.t.app
                .mailbox_items("a", "archive", "Martin")
                .await
                .unwrap();
        items.extend(m.t.app.mailbox_items("a", "inbox", "Druhý").await.unwrap());
        let multi = dir.path().join("multi.zip");
        let res =
            m.t.app
                .write_export_zip(multi.clone(), items)
                .await
                .unwrap();
        assert_eq!((res.exported, res.failed), (4, 0));
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&multi).unwrap()).unwrap();
        let names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert_eq!(
            names.iter().filter(|n| n.starts_with("Martin/")).count(),
            3,
            "{names:?}"
        );
        assert_eq!(
            names.iter().filter(|n| n.starts_with("Druhý/")).count(),
            1,
            "{names:?}"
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
