//! 网盘文件与本机文件系统之间 (Go `api_files.go` 的 OpenFile / SaveFileAs / UploadFiles / UploadFolder):
//! 打开前下载到安装目录下的 `files`, 另存与上传经宿主的文件对话框。

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use serde_json::Value;

use super::{
    App, Args,
    args::reply,
    calendar_support::Creates,
    files::{attachment_type, base_name, nullable, split_ext, too_large},
};
use crate::{AppError, AppResult, gostrings, platform, shell::FileDialog, syncer::Syncer};

const FILES_DIR_NAME: &str = "files";

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "OpenFile" => {
            async {
                reply(
                    app.open_file(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        "SaveFileAs" => {
            async {
                reply(
                    app.save_file_as(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        "UploadFiles" => {
            async {
                reply(
                    app.upload_files(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        "UploadFolder" => {
            async {
                reply(
                    app.upload_folder(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        _ => return None,
    })
}

/// 落地后的文件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LocalFile {
    pub(super) path: String,
    /// 该文件类型可执行, 没有直接打开, 而是在文件夹中选中了它。
    pub(super) revealed: bool,
}

/// 双击即执行代码的类型, 打开时只在文件夹中选中 (Go 的 `dangerousExt`)。
const DANGEROUS_EXT: &[&str] = &[
    ".exe",
    ".com",
    ".scr",
    ".pif",
    ".bat",
    ".cmd",
    ".msi",
    ".msp",
    ".msix",
    ".appx",
    ".appinstaller",
    ".vbs",
    ".vbe",
    ".js",
    ".jse",
    ".wsf",
    ".wsh",
    ".ws",
    ".ps1",
    ".psm1",
    ".psd1",
    ".hta",
    ".cpl",
    ".msc",
    ".lnk",
    ".url",
    ".scf",
    ".reg",
    ".inf",
    ".chm",
    ".jar",
    ".dll",
    ".sys",
    ".application",
    ".gadget",
    ".iso",
    ".img",
    ".vhd",
    ".vhdx",
    ".xll",
    ".settingcontent-ms",
    ".library-ms",
    ".search-ms",
    ".app",
    ".command",
    ".pkg",
    ".dmg",
    ".sh",
];

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub(super) fn is_dangerous(path: &Path) -> bool {
    let name = base_name(path);
    let (_, ext) = split_ext(&name);
    DANGEROUS_EXT.contains(&gostrings::to_lower(ext).as_str())
}

/// 服务端 id 变成安全的路径片段。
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

/// 文件名里去掉 Windows 不允许的字符, 最长 80 个字符 (Go 的 `safeFilename`)。
pub(super) fn safe_filename(subject: &str) -> String {
    let s = subject.trim();
    if s.is_empty() {
        return "email".into();
    }
    let s: String = s
        .chars()
        .map(|r| {
            if "<>:\"/\\|?*".contains(r) || u32::from(r) < 32 {
                '_'
            } else {
                r
            }
        })
        .take(80)
        .collect();
    s.trim_end_matches(['.', ' ']).to_owned()
}

/// 落地用的文件名 (Go 的 `attachmentFilename`)。
pub(super) fn attachment_filename(name: &str) -> String {
    // Go `filepath.Base`: 去掉末尾的分隔符后取最后一段; 全是分隔符时为 "/"。
    let normalized = name.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    let base = match (trimmed.is_empty(), normalized.is_empty()) {
        (false, _) => trimmed.rsplit('/').next().unwrap_or_default(),
        (true, true) => ".",
        (true, false) => "/",
    };
    let base = if name.trim().is_empty() || base == "/" || base == "." {
        "attachment"
    } else {
        base
    };
    let mut out = safe_filename(base);
    if out.is_empty() {
        out = "attachment".into();
    }
    let (stem, _) = split_ext(&out);
    if RESERVED_WINDOWS_NAMES.contains(&gostrings::to_upper(stem).as_str()) {
        out = format!("_{out}");
    }
    out
}

/// 安装目录下的子目录, 不可写时退回用户缓存目录 (Go 的 `localDataDir`)。
/// macOS / iOS 的程序目录在 .app 包内, 往里写文件会破坏包 (签名校验也会失败), 直接用缓存目录。
pub(super) fn local_data_dir(name: &str) -> AppResult<PathBuf> {
    let mobile = cfg!(any(target_os = "ios", target_os = "android"));
    if !cfg!(target_os = "macos")
        && !mobile
        && let Some(install) = platform::install_dir()
    {
        let dir = install.join(name);
        if writable_dir(&dir) {
            return Ok(dir);
        }
    }
    let Some(base) = dirs::cache_dir() else {
        return Err(AppError::new(2081, format!("locate {name} dir")));
    };
    let dir = base.join(crate::paths::dir_name()).join(name);
    std::fs::create_dir_all(&dir).map_err(|err| {
        tracing::warn!(dir = %dir.display(), %err, "create local dir");
        AppError::new(2081, format!("create {name} dir"))
    })?;
    Ok(dir)
}

/// 以实际写一个探针文件为准: 目录权限位在 Windows 上说明不了什么。
fn writable_dir(dir: &Path) -> bool {
    std::fs::create_dir_all(dir).is_ok() && tempfile::NamedTempFile::new_in(dir).is_ok()
}

impl App {
    /// 下载 (若尚未下载) 并用系统程序打开。可执行文件只在文件夹中选中。
    async fn open_file(&self, account_id: &str, id: &str) -> AppResult<LocalFile> {
        let root = tokio::task::spawn_blocking(|| local_data_dir(FILES_DIR_NAME))
            .await
            .map_err(|_| AppError::new(2996, "internal task failed"))??;
        let path = self.local_file(&root, account_id, id).await?;
        let shown = path.to_string_lossy().into_owned();
        if is_dangerous(&path) {
            platform::reveal_path(&path).map_err(|err| {
                tracing::warn!(%err, "reveal file");
                AppError::new(2084, "open file")
            })?;
            return Ok(LocalFile {
                path: shown,
                revealed: true,
            });
        }
        platform::open_path(&path).map_err(|err| {
            tracing::warn!(%err, "open file");
            AppError::new(2084, "open file")
        })?;
        Ok(LocalFile {
            path: shown,
            revealed: false,
        })
    }

    /// 把文件下载到 `<root>/<账号>-<id>-<blob 前缀>/<名称>`。
    /// 目录带节点 id: 同名文件在不同目录里不会互相覆盖; 内容更新后 blobId 变化, 用 blob 前缀区分版本。
    pub(super) async fn local_file(
        &self,
        root: &Path,
        account_id: &str,
        id: &str,
    ) -> AppResult<PathBuf> {
        let n = self.file_node(account_id, id).await?;
        if n.is_directory || n.blob_id.is_empty() {
            return Err(AppError::new(2121, "folders cannot be opened"));
        }
        let blob: String = safe_component(&n.blob_id).chars().take(12).collect();
        let dir = root.join(format!(
            "{}-{}-{blob}",
            safe_component(account_id),
            safe_component(id)
        ));
        let path = dir.join(attachment_filename(&n.name));
        let s = self.pim_syncer(account_id).await?;
        ensure_downloaded(&s, account_id, &n.blob_id, &path).await?;
        Ok(path)
    }

    /// 另存到用户选择的位置, 返回保存路径; 用户取消时为空串。
    async fn save_file_as(&self, account_id: &str, id: &str) -> AppResult<String> {
        let n = self.file_node(account_id, id).await?;
        if n.is_directory || n.blob_id.is_empty() {
            return Err(AppError::new(2121, "folders cannot be downloaded"));
        }
        // 待接: mail.SaveAttachment (同一个流程), 这里是它的最小实现。
        let s = self.pim_syncer(account_id).await?;
        let host = self.pim_desktop();
        let dialog = FileDialog {
            title: self.t("保存附件", &[]),
            default_filename: safe_filename(&n.name),
            filters: Vec::new(),
        };
        let picked = match host {
            Some(h) => h.save_file_dialog(dialog).await,
            None => Err(crate::shell::DialogError),
        };
        let path = picked.map_err(|_| AppError::new(2070, "open save dialog"))?;
        let Some(path) = path else {
            return Ok(String::new());
        };
        download_to(&s, account_id, &n.blob_id, &path).await?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// 选择本地文件上传到目录, 返回上传数量。与 Go 相同不避让重名 (拖入走 UploadPaths 才避让)。
    async fn upload_files(&self, account_id: &str, parent_id: &str) -> AppResult<usize> {
        let s = self.pim_syncer(account_id).await?;
        let dialog = FileDialog {
            title: self.t("上传文件", &[]),
            ..FileDialog::default()
        };
        let picked = match self.pim_desktop() {
            Some(h) => h.open_files_dialog(dialog).await,
            None => Err(crate::shell::DialogError),
        };
        let paths = picked.map_err(|_| AppError::new(2073, "open file dialog"))?;
        let limit = s.max_upload_bytes();
        let mut create = Creates::new();
        for (i, path) in paths.iter().enumerate() {
            let meta = tokio::fs::metadata(path).await.map_err(|err| {
                tracing::warn!(%err, "read upload");
                AppError::new(2074, format!("read {}", base_name(path)))
            })?;
            if limit > 0 && meta.len() > limit {
                return Err(too_large(&base_name(path), meta.len(), limit));
            }
            let data = tokio::fs::read(path).await.map_err(|err| {
                tracing::warn!(%err, "open upload");
                AppError::new(2074, format!("open {}", base_name(path)))
            })?;
            let up = s
                .upload_blob(account_id, &attachment_type(path, ""), data)
                .await?;
            create.insert(
                format!("f{i}"),
                serde_json::json!({
                    "parentId": nullable(parent_id),
                    "name": base_name(path),
                    "blobId": up.blob_id,
                    "type": attachment_type(path, &up.content_type),
                }),
            );
        }
        if create.is_empty() {
            return Ok(0);
        }
        let n = create.len();
        self.set_files(account_id, create, Default::default(), &[])
            .await?;
        Ok(n)
    }

    /// 选择本地文件夹整个上传。
    async fn upload_folder(&self, account_id: &str, parent_id: &str) -> AppResult<usize> {
        let dialog = FileDialog {
            title: self.t("上传文件夹", &[]),
            ..FileDialog::default()
        };
        let picked = match self.pim_desktop() {
            Some(h) => h.open_directory_dialog(dialog).await,
            None => Err(crate::shell::DialogError),
        };
        let Some(dir) = picked? else {
            return Ok(0);
        };
        self.upload_paths(account_id, parent_id, &[dir]).await
    }
}

/// 已存在且非空时直接复用; 否则下载到 .part 再改名, 中途失败不会留下一个看起来完整、实际被截断的文件。
pub(super) async fn ensure_downloaded(
    s: &Syncer,
    account_id: &str,
    blob_id: &str,
    path: &Path,
) -> AppResult<()> {
    if tokio::fs::metadata(path).await.is_ok_and(|m| m.len() > 0) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|err| {
            tracing::warn!(%err, "create file dir");
            AppError::new(2081, "create attachment dir")
        })?;
    }
    download_to(s, account_id, blob_id, path).await?;
    // 打上来自互联网的标记: Office 以受保护视图打开, SmartScreen 会检查可执行文件。
    platform::mark_from_internet(path);
    Ok(())
}

/// 下载 blob 到 `path` (先写 .part 再改名)。
async fn download_to(s: &Syncer, account_id: &str, blob_id: &str, path: &Path) -> AppResult<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_names_like_go() {
        assert_eq!(safe_component("a/b:c-d_e"), "a_b_c-d_e");
        assert_eq!(attachment_filename("..\\evil/../x.txt"), "x.txt");
        assert_eq!(attachment_filename(""), "attachment");
        assert_eq!(attachment_filename("CON.txt"), "_CON.txt");
        assert_eq!(attachment_filename("a:b?.pdf"), "a_b_.pdf");
        assert_eq!(safe_filename("x. "), "x");
        assert!(is_dangerous(Path::new("setup.EXE")));
        assert!(!is_dangerous(Path::new("report.pdf")));
    }
}
