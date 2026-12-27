//! 附件落地到本地目录后交给系统程序打开 (Go `api_attachment_local.go`), 以及打开邮件里的 .eml 附件。
//!
//! 目录优先放在程序安装目录下的 attachments: 用户找得到, 卸载时一并清掉。
//! 安装在不可写位置 (旧版装进了 Program Files、macOS 的 .app 包内) 时退回用户缓存目录。
//!
//! 每封邮件一个子目录, 同名附件不会互相覆盖; 已下载过的直接复用, 再次点击秒开。
//! 路径与文件名由这里按缓存决定, 不接受界面给的文件名, 避免拼出指向附件目录之外的路径。

use std::{
    collections::HashSet,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
};

use serde::Serialize;
use serde_json::Value;

use super::{App, Args, args::reply, attachment::file_ext};
use crate::{
    AppError, AppResult, emlfile, gostrings,
    platform::{self, PlatformError},
    store::Attachment,
};

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "OpenAttachment",
    "RevealAttachment",
    "DragAttachment",
    "DownloadAllAttachments",
    "OpenEmlAttachment",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    let ids = || -> AppResult<(String, String, String)> {
        Ok((args.get(0)?, args.get(1)?, args.get(2)?))
    };
    Some(match method {
        "OpenAttachment" => {
            async {
                let (account, email, blob) = ids()?;
                reply(app.open_attachment(&account, &email, &blob).await?)
            }
            .await
        }
        "RevealAttachment" => {
            async {
                let (account, email, blob) = ids()?;
                reply(app.reveal_attachment(&account, &email, &blob).await?)
            }
            .await
        }
        // 把附件拖到文件夹 / 桌面: 这里只落地并返回路径, 真正的拖动由桌面壳接着做
        // (src-tauri/src/bridge.rs)。路径由内核按缓存决定, 界面给不了任意文件。
        "DragAttachment" => {
            async {
                let (account, email, blob) = ids()?;
                let path = app.local_attachment(&account, &email, &blob).await?;
                reply(path.to_string_lossy().into_owned())
            }
            .await
        }
        "DownloadAllAttachments" => {
            async {
                let (account, email): (String, String) = (args.get(0)?, args.get(1)?);
                reply(app.download_all_attachments(&account, &email).await?)
            }
            .await
        }
        "OpenEmlAttachment" => {
            async {
                let (account, email, blob) = ids()?;
                app.open_eml_attachment(&account, &email, &blob).await
            }
            .await
        }
        _ => return None,
    })
}

const ATTACHMENTS_DIR: &str = "attachments";

/// 用系统程序打开文件、在文件夹中选中 (测试换成记录调用的实现, 不真的启动程序)。
pub(crate) trait FileOpener: Send + Sync {
    fn open(&self, path: &Path) -> Result<(), PlatformError>;
    fn reveal(&self, path: &Path) -> Result<(), PlatformError>;
}

struct SystemOpener;

impl FileOpener for SystemOpener {
    fn open(&self, path: &Path) -> Result<(), PlatformError> {
        platform::open_path(path)
    }

    fn reveal(&self, path: &Path) -> Result<(), PlatformError> {
        platform::reveal_path(path)
    }
}

/// 当前用的 [`FileOpener`]。
#[derive(Default)]
pub(crate) struct Files {
    opener: RwLock<Option<Arc<dyn FileOpener>>>,
}

impl Files {
    fn get(&self) -> Arc<dyn FileOpener> {
        self.opener
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| Arc::new(SystemOpener))
    }

    #[cfg(test)]
    pub(super) fn set(&self, opener: Arc<dyn FileOpener>) {
        *self.opener.write().unwrap_or_else(PoisonError::into_inner) = Some(opener);
    }
}

/// 落地后的附件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LocalAttachment {
    path: String,
    /// 为真表示该文件类型可执行, 没有直接打开, 而是在文件夹中选中了它。
    revealed: bool,
}

/// 双击即执行代码的类型, 点击时只在文件夹中选中, 不直接打开。
pub(crate) fn dangerous_ext(ext: &str) -> bool {
    matches!(
        gostrings::to_lower(ext).as_str(),
        ".exe"
            | ".com"
            | ".scr"
            | ".pif"
            | ".bat"
            | ".cmd"
            | ".msi"
            | ".msp"
            | ".msix"
            | ".appx"
            | ".appinstaller"
            | ".vbs"
            | ".vbe"
            | ".js"
            | ".jse"
            | ".wsf"
            | ".wsh"
            | ".ws"
            | ".ps1"
            | ".psm1"
            | ".psd1"
            | ".hta"
            | ".cpl"
            | ".msc"
            | ".lnk"
            | ".url"
            | ".scf"
            | ".reg"
            | ".inf"
            | ".chm"
            | ".jar"
            | ".dll"
            | ".sys"
            | ".application"
            | ".gadget"
            | ".iso"
            | ".img"
            | ".vhd"
            | ".vhdx"
            | ".xll"
            | ".settingcontent-ms"
            | ".library-ms"
            | ".search-ms"
            | ".app"
            | ".command"
            | ".pkg"
            | ".dmg"
            | ".sh"
    )
}

const RESERVED_WINDOWS_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 把邮件主题 (或附件名) 变成可用的文件名。Windows 对文件名字符与长度都有限制,
/// 主题里的冒号、斜杠在 "Re: 合同/报价" 这类邮件里几乎必然出现。
pub(crate) fn safe_filename(subject: &str) -> String {
    let s = subject.trim();
    if s.is_empty() {
        return "email".to_owned();
    }
    let s: String = s
        .chars()
        .map(|r| {
            if "<>:\"/\\|?*".contains(r) || (r as u32) < 32 {
                '_'
            } else {
                r
            }
        })
        .take(80)
        .collect();
    s.trim_end_matches(['.', ' ']).to_owned()
}

/// 把服务端 id 变成安全的路径片段。
pub(super) fn safe_component(id: &str) -> String {
    id.chars()
        .map(|r| {
            if r.is_ascii_alphanumeric() || r == '-' || r == '_' {
                r
            } else {
                '_'
            }
        })
        .collect()
}

/// 附件名的最后一段 (Go 的 `filepath.Base(strings.ReplaceAll(name, "\\", "/"))`)。
fn attachment_base(name: &str) -> String {
    let mut s = name.replace('\\', "/");
    // Windows 上 filepath.Base 先去掉盘符 ("C:evil.exe" 的盘符是 "C:")。
    if cfg!(windows)
        && s.len() >= 2
        && s.as_bytes()[1] == b':'
        && s.as_bytes()[0].is_ascii_alphabetic()
    {
        s.drain(..2);
    }
    if s.is_empty() {
        return ".".to_owned();
    }
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
        return if cfg!(windows) { "\\" } else { "/" }.to_owned();
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
}

fn attachment_filename(att: &Attachment) -> String {
    attachment_filename_of(&att.name)
}

/// 落地用的文件名 (Go 的 `attachmentFilename`): 只取最后一段, 去掉不允许的字符, 避开 Windows 保留名。
pub(super) fn attachment_filename_of(raw: &str) -> String {
    let base = attachment_base(raw);
    let base = if raw.trim().is_empty() || base == "." || base == "/" {
        "attachment".to_owned()
    } else {
        base
    };
    let mut name = safe_filename(&base);
    if name.is_empty() {
        name = "attachment".to_owned();
    }
    let stem = name.strip_suffix(file_ext(&name)).unwrap_or(&name);
    if RESERVED_WINDOWS_NAMES.contains(&gostrings::to_upper(stem).as_str()) {
        name.insert(0, '_');
    }
    name
}

/// 同一封邮件内给重名附件加序号: 两个 image.png 不能互相覆盖。
fn unique_name(name: &str, used: &mut HashSet<String>) -> String {
    let ext = file_ext(name);
    let stem = name.strip_suffix(ext).unwrap_or(name);
    let mut candidate = name.to_owned();
    let mut n = 2;
    while used.contains(&gostrings::to_lower(&candidate)) {
        candidate = format!("{stem} ({n}){ext}");
        n += 1;
    }
    used.insert(gostrings::to_lower(&candidate));
    candidate
}

/// 以实际写一个探针文件为准: 目录权限位在 Windows 上说明不了什么。
fn writable_dir(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    tempfile::Builder::new()
        .prefix(".probe-")
        .tempfile_in(dir)
        .is_ok()
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        b.mode(0o700);
    }
    b.create(dir)
}

/// 用户缓存目录下本程序的目录 (Go 的 `os.UserCacheDir()/<目录名>`)。
pub(super) fn user_cache_base() -> Option<PathBuf> {
    dirs::cache_dir().map(|base| base.join(crate::paths::dir_name()))
}

impl App {
    /// 本机目录的根: 换过的 (测试、移动端) 优先。测试里没换时用临时目录, 绝不碰真实目录。
    pub(super) fn local_base_override(&self) -> Option<PathBuf> {
        let base = self.compose.local_base();
        if cfg!(test) && base.is_none() {
            return Some(std::env::temp_dir().join("czlmail-rust-test-local"));
        }
        base
    }

    /// 安装目录下的子目录, 不可写时退回用户缓存目录, 必要时创建 (Go 的 `localDataDir`)。
    pub(crate) fn local_data_dir(&self, name: &str) -> AppResult<PathBuf> {
        let fail = |what: &str| AppError::new(2081, format!("{what} {name} dir"));
        if let Some(base) = self.local_base_override() {
            let dir = base.join(name);
            create_private_dir(&dir).map_err(|_| fail("create"))?;
            return Ok(dir);
        }
        // macOS / iOS 的程序目录在 .app 包内, 往里写文件会破坏包 (签名校验也会失败), 直接用缓存目录。
        if !cfg!(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android"
        )) && let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            let dir = parent.join(name);
            if writable_dir(&dir) {
                return Ok(dir);
            }
        }
        let dir = user_cache_base().ok_or_else(|| fail("locate"))?.join(name);
        create_private_dir(&dir).map_err(|err| {
            tracing::warn!(%err, "create local dir");
            fail("create")
        })?;
        Ok(dir)
    }

    /// 邮件附件的落地目录与各附件的文件名 (与 attachments 下标对应)。
    async fn attachment_plan(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
    ) -> AppResult<(Vec<Attachment>, PathBuf, Vec<String>)> {
        let view = self.attachment_view(account_id, email_id).await?;
        let root = self.local_data_dir(ATTACHMENTS_DIR)?;
        // 目录名带主题便于用户在文件管理器里认出来, 带 id 保证不同邮件不撞名。
        let subject: String = safe_filename(&view.subject).chars().take(40).collect();
        let folder = format!(
            "{} ({}-{})",
            subject.trim_end_matches(['.', ' ']),
            safe_component(account_id),
            safe_component(email_id)
        );
        let mut used = HashSet::new();
        let names = view
            .attachments
            .iter()
            .map(|a| unique_name(&attachment_filename(a), &mut used))
            .collect();
        Ok((view.attachments, root.join(folder), names))
    }

    /// 已存在且非空时直接复用; 否则下载 (先写 .part 再改名), 打上来自互联网的标记。
    pub(crate) async fn ensure_downloaded(
        self: &Arc<Self>,
        account_id: &str,
        blob_id: &str,
        path: &Path,
    ) -> AppResult<PathBuf> {
        if std::fs::metadata(path).is_ok_and(|m| m.len() > 0) {
            return Ok(path.to_path_buf());
        }
        if let Some(dir) = path.parent() {
            create_private_dir(dir).map_err(|err| {
                tracing::warn!(%err, "create attachment dir");
                AppError::new(2081, "create attachment dir")
            })?;
        }
        self.write_blob_to(account_id, blob_id, path).await?;
        // Office 以受保护视图打开, SmartScreen 会检查可执行文件。
        platform::mark_from_internet(path);
        Ok(path.to_path_buf())
    }

    /// 确保附件已落地并返回路径。附件必须属于该邮件。
    pub(crate) async fn local_attachment(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
        blob_id: &str,
    ) -> AppResult<PathBuf> {
        let (atts, dir, names) = self.attachment_plan(account_id, email_id).await?;
        let Some(i) = atts.iter().position(|a| a.blob_id == blob_id) else {
            return Err(not_in_email());
        };
        let name = names.get(i).cloned().unwrap_or_default();
        self.ensure_downloaded(account_id, blob_id, &dir.join(name))
            .await
    }

    async fn run_opener(
        self: &Arc<Self>,
        path: PathBuf,
        reveal: bool,
    ) -> Result<(), PlatformError> {
        let opener = self.compose.files.get();
        tokio::task::spawn_blocking(move || {
            if reveal {
                opener.reveal(&path)
            } else {
                opener.open(&path)
            }
        })
        .await
        .unwrap_or(Err(PlatformError::Unsupported))
    }

    /// 下载 (若尚未下载) 并用系统默认程序打开附件。
    ///
    /// 可执行类附件不直接运行, 改为在文件夹里选中: 邮件附件是投递恶意程序的头号渠道,
    /// 点一下附件就运行不能是默认行为。
    async fn open_attachment(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
        blob_id: &str,
    ) -> AppResult<LocalAttachment> {
        let path = self.local_attachment(account_id, email_id, blob_id).await?;
        let shown = path.to_string_lossy().into_owned();
        if dangerous_ext(file_ext(&shown)) {
            self.run_opener(path, true).await?;
            return Ok(LocalAttachment {
                path: shown,
                revealed: true,
            });
        }
        self.run_opener(path, false).await.map_err(|err| {
            tracing::warn!(error = %err, "open attachment");
            AppError::new(2084, "open attachment")
        })?;
        Ok(LocalAttachment {
            path: shown,
            revealed: false,
        })
    }

    /// 下载 (若尚未下载) 并在文件管理器中选中附件。
    async fn reveal_attachment(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
        blob_id: &str,
    ) -> AppResult<String> {
        let path = self.local_attachment(account_id, email_id, blob_id).await?;
        let shown = path.to_string_lossy().into_owned();
        self.run_opener(path, true).await?;
        Ok(shown)
    }

    /// 下载一封邮件的全部附件 (内嵌图片除外) 并打开所在文件夹。
    async fn download_all_attachments(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
    ) -> AppResult<String> {
        let (atts, dir, names) = self.attachment_plan(account_id, email_id).await?;
        let mut last = None;
        for (att, name) in atts.iter().zip(&names) {
            if att.inline {
                continue;
            }
            last = Some(
                self.ensure_downloaded(account_id, &att.blob_id, &dir.join(name))
                    .await?,
            );
        }
        let Some(last) = last else {
            return Err(AppError::new(2082, "email has no attachments"));
        };
        self.run_opener(last, true).await?;
        Ok(dir.to_string_lossy().into_owned())
    }

    /// 解析邮件里的 .eml 附件 (message/rfc822)。附件必须属于这封邮件, 不接受任意 blob id。
    async fn open_eml_attachment(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
        blob_id: &str,
    ) -> AppResult<Value> {
        let view = self.attachment_view(account_id, email_id).await?;
        if !view.attachments.iter().any(|a| a.blob_id == blob_id) {
            return Err(not_in_email());
        }
        let limit = emlfile::MAX_BYTES as u64;
        let raw = match self.read_blob(account_id, blob_id, Some(limit)).await {
            Ok(raw) => raw,
            Err(super::attachment::BlobError::Open(err)) => return Err(err),
            Err(super::attachment::BlobError::Read(err)) => {
                tracing::warn!(error = %err, "download eml attachment");
                return Err(AppError::new(2072, "download attachment"));
            }
        };
        if raw.len() > emlfile::MAX_BYTES {
            return Err(AppError::new(
                2452,
                format!("email file larger than {} MB", emlfile::MAX_BYTES >> 20),
            ));
        }
        let account = account_id.to_owned();
        self.blocking(move |a| a.register_eml(raw, account)).await
    }
}

fn not_in_email() -> AppError {
    AppError::new(2082, "attachment not found in this email")
}

/// 校验 AI 指定的保存目录: 必须是绝对路径, 不存在时创建 (Go 的 `mcpTargetDir`, 给 MCP 的 save_attachment 用)。
pub(crate) fn mcp_target_dir(dir: &str) -> AppResult<PathBuf> {
    let p = Path::new(dir);
    if !p.is_absolute() {
        return Err(AppError::new(
            2083,
            format!("directory must be an absolute path: {dir:?}"),
        ));
    }
    let p: PathBuf = p.components().collect();
    create_private_dir(&p).map_err(|err| {
        tracing::warn!(%err, "create target dir");
        AppError::new(2081, "create directory")
    })?;
    Ok(p)
}

/// 把已落地的附件复制到 `dir`, 重名时加序号, 从不覆盖用户已有的文件 (Go 的 `copyNoOverwrite`)。
pub(crate) fn copy_no_overwrite(src: &Path, dir: &Path, name: &str) -> AppResult<PathBuf> {
    let fail = |what: &'static str| {
        move |err: std::io::Error| {
            tracing::warn!(%err, what, "copy attachment");
            AppError::new(2071, what)
        }
    };
    let data = std::fs::read(src).map_err(fail("read attachment"))?;
    let ext = file_ext(name);
    let stem = name.strip_suffix(ext).unwrap_or(name);
    let mut n = 1;
    let (mut out, path) = loop {
        let path = if n > 1 {
            dir.join(format!("{stem} ({n}){ext}"))
        } else {
            dir.join(name)
        };
        // create_new: 检查与创建是一步, 不会在两者之间被别的文件抢占。
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => break (f, path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && n <= 999 => n += 1,
            Err(err) => return Err(fail("create file")(err)),
        }
    };
    if let Err(err) = out.write_all(&data) {
        drop(out);
        let _ = std::fs::remove_file(&path);
        return Err(fail("copy attachment")(err));
    }
    drop(out);
    platform::mark_from_internet(&path);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::app::testing::TestApp;

    #[test]
    fn test_copy_no_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.pdf");
        std::fs::write(&src, "new").unwrap();
        let dst = dir.path().join("out");
        assert!(mcp_target_dir("relative/path").is_err());
        mcp_target_dir(dst.to_str().unwrap()).unwrap();
        std::fs::write(dst.join("a.pdf"), "mine").unwrap();

        let p = copy_no_overwrite(&src, &dst, "a.pdf").unwrap();
        assert_eq!(p.file_name().unwrap(), "a (2).pdf");
        assert_eq!(std::fs::read_to_string(dst.join("a.pdf")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
    }

    #[test]
    fn attachment_names_are_safe_and_unique() {
        let att = |name: &str| Attachment {
            name: name.into(),
            ..Attachment::default()
        };
        assert_eq!(attachment_filename(&att("..\\..\\evil.txt")), "evil.txt");
        assert_eq!(attachment_filename(&att("a/b/c.pdf")), "c.pdf");
        assert_eq!(attachment_filename(&att("  ")), "attachment");
        assert_eq!(attachment_filename(&att("..")), "attachment");
        assert_eq!(attachment_filename(&att("con.txt")), "_con.txt");
        assert_eq!(attachment_filename(&att("Re: 合同?.doc")), "Re_ 合同_.doc");
        let mut used = HashSet::new();
        assert_eq!(unique_name("image.png", &mut used), "image.png");
        assert_eq!(unique_name("IMAGE.png", &mut used), "IMAGE (2).png");
        assert_eq!(unique_name("image.png", &mut used), "image (3).png");
        assert_eq!(safe_component("s2~a:b"), "s2_a_b");
        assert_eq!(safe_filename(""), "email");
        assert_eq!(safe_filename(" a. "), "a");
        assert!(dangerous_ext(".EXE") && dangerous_ext(".sh") && !dangerous_ext(".pdf"));
    }

    /// 记下要打开 / 选中的文件, 不真的启动程序。
    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(bool, PathBuf)>>,
    }

    impl FileOpener for Recorder {
        fn open(&self, path: &Path) -> Result<(), PlatformError> {
            self.calls.lock().unwrap().push((false, path.to_path_buf()));
            Ok(())
        }

        fn reveal(&self, path: &Path) -> Result<(), PlatformError> {
            self.calls.lock().unwrap().push((true, path.to_path_buf()));
            Ok(())
        }
    }

    const EML: &[u8] = b"From: Bob <bob@example.com>\r\n\
        To: you@example.com\r\n\
        Subject: hello: world\r\n\
        Content-Type: multipart/mixed; boundary=r\r\n\
        \r\n\
        --r\r\n\
        Content-Type: text/plain\r\n\
        \r\n\
        body\r\n\
        --r\r\n\
        Content-Type: text/plain; name=notes.txt\r\n\
        Content-Disposition: attachment; filename=notes.txt\r\n\
        \r\n\
        some notes\r\n\
        --r\r\n\
        Content-Type: application/octet-stream; name=run.exe\r\n\
        Content-Disposition: attachment; filename=run.exe\r\n\
        \r\n\
        MZ\r\n\
        --r\r\n\
        Content-Type: message/rfc822; name=inner.eml\r\n\
        Content-Disposition: attachment; filename=inner.eml\r\n\
        \r\n\
        From: x@example.com\r\n\
        Subject: inner\r\n\
        \r\n\
        inner body\r\n\
        --r--\r\n";

    /// .eml 里的附件落地、打开、选中, 可执行文件只选中; 内嵌的 .eml 附件能再打开。
    #[tokio::test]
    async fn attachments_land_in_a_folder_per_email() {
        let t = TestApp::new();
        t.app.set_local_base(t.dir.path().to_path_buf());
        let rec = Arc::new(Recorder::default());
        t.app.compose.files.set(rec.clone());
        let d = t.app.register_eml(EML.to_vec(), "acc".into()).unwrap();
        let id = d["id"].as_str().unwrap().to_owned();
        let blob = |i: usize| d["attachments"][i]["blobId"].as_str().unwrap().to_owned();

        let got = t
            .app
            .call(
                "OpenAttachment",
                vec![json!("acc"), json!(id), json!(blob(0))],
            )
            .await
            .unwrap();
        assert_eq!(got["revealed"], false);
        let path = PathBuf::from(got["path"].as_str().unwrap());
        assert_eq!(path.file_name().unwrap(), "notes.txt");
        assert_eq!(std::fs::read(&path).unwrap(), b"some notes");
        let folder = path.parent().unwrap();
        assert!(folder.starts_with(t.dir.path().join(ATTACHMENTS_DIR)));
        let folder_name = folder.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            folder_name.starts_with("hello_ world (acc-eml_"),
            "{folder_name}"
        );

        let exe = t
            .app
            .call(
                "OpenAttachment",
                vec![json!("acc"), json!(id), json!(blob(1))],
            )
            .await
            .unwrap();
        assert_eq!(exe["revealed"], true);
        let calls = rec.calls.lock().unwrap().clone();
        assert_eq!(
            calls.iter().map(|(r, _)| *r).collect::<Vec<_>>(),
            vec![false, true]
        );

        let revealed = t
            .app
            .call(
                "RevealAttachment",
                vec![json!("acc"), json!(id), json!(blob(0))],
            )
            .await
            .unwrap();
        assert_eq!(revealed, json!(path.to_string_lossy()));
        // 拖出: 只落地并给出同一个路径, 不调用系统程序; 别的邮件的 blob 不给。
        let opened = rec.calls.lock().unwrap().len();
        let dragged = t
            .app
            .call(
                "DragAttachment",
                vec![json!("acc"), json!(id), json!(blob(0))],
            )
            .await
            .unwrap();
        assert_eq!(dragged, json!(path.to_string_lossy()));
        assert_eq!(rec.calls.lock().unwrap().len(), opened);
        let err = t
            .app
            .call(
                "DragAttachment",
                vec![json!("acc"), json!(id), json!("other")],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2082);
        let dir = t
            .app
            .call("DownloadAllAttachments", vec![json!("acc"), json!(id)])
            .await
            .unwrap();
        assert_eq!(dir, json!(folder.to_string_lossy()));

        // 不属于这封邮件的 blob: 2082。
        let err = t
            .app
            .call(
                "OpenAttachment",
                vec![json!("acc"), json!(id), json!("other")],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2082);

        let inner = t
            .app
            .call(
                "OpenEmlAttachment",
                vec![json!("acc"), json!(id), json!(blob(2))],
            )
            .await
            .unwrap();
        assert_eq!(inner["subject"], "inner");
        assert_eq!(inner["accountId"], "acc");
        let err = t
            .app
            .call(
                "OpenEmlAttachment",
                vec![json!("acc"), json!(id), json!("x")],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2082);
    }
}
