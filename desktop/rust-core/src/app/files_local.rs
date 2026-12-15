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
    attachment_local::{attachment_filename_of, dangerous_ext, safe_component},
    calendar_support::Creates,
    files::{attachment_type, base_name, nullable, split_ext, too_large},
};
use crate::{AppError, AppResult, platform, shell::FileDialog};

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

pub(super) fn is_dangerous(path: &Path) -> bool {
    let name = base_name(path);
    let (_, ext) = split_ext(&name);
    dangerous_ext(ext)
}

impl App {
    /// 下载 (若尚未下载) 并用系统程序打开。可执行文件只在文件夹中选中。
    async fn open_file(&self, account_id: &str, id: &str) -> AppResult<LocalFile> {
        let Some(app) = self.arc() else {
            return Err(AppError::new(2996, "internal task failed"));
        };
        let root = app.blocking(|a| a.local_data_dir(FILES_DIR_NAME)).await?;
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
        let path = dir.join(attachment_filename_of(&n.name));
        let Some(app) = self.arc() else {
            return Err(AppError::new(2996, "internal task failed"));
        };
        app.ensure_downloaded(account_id, &n.blob_id, &path).await
    }

    /// 另存到用户选择的位置, 返回保存路径; 用户取消时为空串 (同 Go: 走保存附件的流程)。
    async fn save_file_as(&self, account_id: &str, id: &str) -> AppResult<String> {
        let n = self.file_node(account_id, id).await?;
        if n.is_directory || n.blob_id.is_empty() {
            return Err(AppError::new(2121, "folders cannot be downloaded"));
        }
        let Some(app) = self.arc() else {
            return Err(AppError::new(2996, "internal task failed"));
        };
        app.save_attachment(account_id, &n.blob_id, &n.name).await
    }

    /// 选择本地文件上传到目录, 返回上传数量。与 Go 相同不避让重名 (拖入走 UploadPaths 才避让)。
    async fn upload_files(&self, account_id: &str, parent_id: &str) -> AppResult<usize> {
        let s = self.pim_syncer(account_id).await?;
        let dialog = FileDialog {
            title: self.t("上传文件", &[]),
            ..FileDialog::default()
        };
        let picked = match self.desktop_host() {
            Some(h) => h.open_files_dialog(dialog).await,
            None => Err(crate::shell::DialogError::failed()),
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
        let picked = match self.desktop_host() {
            Some(h) => h.open_directory_dialog(dialog).await,
            None => Err(crate::shell::DialogError::failed()),
        };
        let Some(dir) = picked? else {
            return Ok(0);
        };
        self.upload_paths(account_id, parent_id, &[dir]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_names_like_go() {
        assert_eq!(safe_component("a/b:c-d_e"), "a_b_c-d_e");
        assert_eq!(attachment_filename_of("..\\evil/../x.txt"), "x.txt");
        assert_eq!(attachment_filename_of(""), "attachment");
        assert_eq!(attachment_filename_of("CON.txt"), "_CON.txt");
        // Windows 上 Go 的 filepath.Base 先去掉盘符 ("a:" 是盘符)。
        let want = if cfg!(windows) { "b_.pdf" } else { "a_b_.pdf" };
        assert_eq!(attachment_filename_of("a:b?.pdf"), want);
        assert_eq!(super::super::attachment_local::safe_filename("x. "), "x");
        assert!(is_dangerous(Path::new("setup.EXE")));
        assert!(!is_dangerous(Path::new("report.pdf")));
    }
}
