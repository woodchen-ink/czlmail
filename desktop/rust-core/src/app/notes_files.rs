//! 笔记与本机文件之间: 附件、导入导出、打开与预览链接、正文里的图片 (Go `api_notes.go` 的附件部分、
//! `api_notes_files.go`、`api_notes_preview.go`、`notes_resource.go`)。
//!
//! 本机路径只经界面 (拖放、系统对话框) 进来; MCP 只能交字节, 不能让 AI 指定任意本机路径。

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::Value;
use tokio::time::timeout;

use super::{App, Args, LocalMethod, args::reply, notes_api::string_arg};
use crate::{
    AppError, AppResult,
    local_http::{LocalRequest, LocalResponse},
    notes::{self, Entry, ImportResult, ImportedFile, MAX_ATTACHMENT, NoteError, Service},
    shell::{DialogError, FileDialog},
};

/// 导入一个文件夹最多这么多个文件。
const MAX_FOLDER_FILES: usize = 5000;
/// 一次拖进来的文件数上限。
const MAX_DROPPED: usize = 100;
/// 取附件内容的上限 (OpenNoteLink / PreviewNoteLink)。
const ATTACHMENT_WAIT: Duration = Duration::from_secs(60);
/// 导出整个库的上限。
const EXPORT_WAIT: Duration = Duration::from_secs(600);

/// 可执行类扩展名 (与邮件附件共用一份): 只在文件夹中选中, 不交给系统程序运行。
/// 扩展名同 Go 的 `filepath.Ext`: 最后一个 `.` 起的部分。
fn dangerous(name: &str) -> bool {
    let ext = name.rfind('.').map_or("", |i| &name[i..]);
    super::attachment_local::dangerous_ext(ext)
}

/// 预览链接的结果: 只描述可以内联显示的资源, 从不启动外部程序。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NoteLinkPreview {
    entry: Entry,
    preview_type: String,
}

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "AddNoteAttachment" => |a, args| {
            reply(add_note_attachment(
                a,
                &string_arg(args, 0)?,
                &string_arg(args, 1)?,
                args.get::<Option<i64>>(2)?.unwrap_or_default(),
                &string_arg(args, 3)?,
                &string_arg(args, 4)?,
            )?)
        },
        "AttachNotePaths" => |a, args| {
            let paths = args.get::<Option<Vec<String>>>(3)?.unwrap_or_default();
            reply(attach_note_paths(
                a,
                &string_arg(args, 0)?,
                &string_arg(args, 1)?,
                args.get::<Option<i64>>(2)?.unwrap_or_default(),
                &paths,
            )?)
        },
        _ => return None,
    })
}

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "ImportNoteFolder",
    "ExportNoteVault",
    "OpenNoteLink",
    "PreviewNoteLink",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "ImportNoteFolder" => import_note_folder(app, string_arg(args, 0)).await,
        "ExportNoteVault" => export_note_vault(app, string_arg(args, 0)).await,
        "OpenNoteLink" => open_note_link(app, args).await,
        "PreviewNoteLink" => preview_note_link(app, args).await,
        _ => return None,
    })
}

/// 剪贴板里的字节先落到本机, 再给出 Markdown 片段。
fn add_note_attachment(
    a: &App,
    vault: &str,
    id: &str,
    revision: i64,
    name: &str,
    encoded: &str,
) -> AppResult<notes::AttachmentResult> {
    if encoded.len() > MAX_ATTACHMENT.div_ceil(3) * 4 {
        return Err(NoteError::Invalid.into());
    }
    let data = STANDARD.decode(encoded).map_err(|_| NoteError::Invalid)?;
    let out = a
        .note_service()?
        .add_attachment(vault, id, revision, name, &data)?;
    a.wake_notes(true);
    Ok(out)
}

/// 读一个拖进来的本机文件: 必须是普通文件且不超过附件上限。
fn read_dropped(path: &Path) -> Result<(String, Vec<u8>), NoteError> {
    let mut file = std::fs::File::open(path).map_err(|_| NoteError::Invalid)?;
    let info = file.metadata().map_err(|_| NoteError::Invalid)?;
    let size = usize::try_from(info.len()).unwrap_or(usize::MAX);
    if !info.is_file() || size > MAX_ATTACHMENT {
        return Err(NoteError::Invalid);
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(u64::try_from(MAX_ATTACHMENT).unwrap_or(u64::MAX) + 1)
        .read_to_end(&mut data)
        .map_err(|_| NoteError::Invalid)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok((name, data))
}

/// 界面拖放专用; 没有任何 MCP 工具能传本机路径。
fn attach_note_paths(
    a: &App,
    vault: &str,
    id: &str,
    revision: i64,
    paths: &[String],
) -> AppResult<Vec<notes::AttachmentResult>> {
    if paths.len() > MAX_DROPPED {
        return Err(NoteError::Invalid.into());
    }
    let service = a.note_service()?;
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let (name, data) = read_dropped(Path::new(path))?;
        out.push(service.add_attachment(vault, id, revision, &name, &data)?);
    }
    a.wake_notes(true);
    Ok(out)
}

/// 选文件夹 (系统对话框是用户对本机文件的明确授权)。没有挂上宿主时按对话框打不开报错。
/// 标题由调用方经 `app.t("…")` 译好: 原文要写在 `t(` 里, 后端文案检查才扫得到。
async fn pick_directory(app: &Arc<App>, title: String) -> AppResult<Option<PathBuf>> {
    let host = app.desktop_host().ok_or_else(DialogError::failed)?;
    let dialog = FileDialog {
        title,
        ..FileDialog::default()
    };
    Ok(host.open_directory_dialog(dialog).await?)
}

/// 用系统对话框选一个 Markdown 笔记库导入; MCP 只收提供的字节。
async fn import_note_folder(app: &Arc<App>, vault: AppResult<String>) -> AppResult<Value> {
    let vault = vault?;
    let Some(root) = pick_directory(app, app.t("导入 Markdown 笔记库", &[])).await? else {
        return reply(ImportResult::default());
    };
    let (result, outcome) = app
        .blocking(move |a| Ok(import_folder(a, &vault, &root)))
        .await?;
    outcome?;
    reply(result)
}

/// 遍历文件夹逐个导入 (Go 的 `filepath.WalkDir`, 按文件名字节序)。点开头的目录整个跳过,
/// 点开头的文件记为跳过; 遇到符号链接、过多或过大的文件就停下。中途失败时已导入的照样计数。
fn import_folder(a: &App, vault: &str, root: &Path) -> (ImportResult, AppResult<()>) {
    let mut walk = FolderImport {
        app: a,
        vault,
        root,
        count: 0,
        result: ImportResult {
            saved_locally: true,
            ..ImportResult::default()
        },
    };
    let outcome = walk.dir(root);
    (walk.result, outcome)
}

struct FolderImport<'a> {
    app: &'a App,
    vault: &'a str,
    root: &'a Path,
    count: usize,
    result: ImportResult,
}

impl FolderImport<'_> {
    fn dir(&mut self, dir: &Path) -> AppResult<()> {
        let mut items: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)
            .and_then(|it| it.collect::<Result<_, _>>())
            .map_err(|_| NoteError::Storage)?;
        items.sort_by_key(std::fs::DirEntry::file_name);
        for item in items {
            let name = item.file_name().to_string_lossy().into_owned();
            let kind = item.file_type().map_err(|_| NoteError::Storage)?;
            if name.starts_with('.') {
                if !kind.is_dir() {
                    self.result.skipped += 1;
                }
                continue;
            }
            if kind.is_symlink() {
                return Err(NoteError::Invalid.into());
            }
            let path = item.path();
            if kind.is_dir() {
                self.dir(&path)?;
                continue;
            }
            self.file(&path)?;
        }
        Ok(())
    }

    fn file(&mut self, path: &Path) -> AppResult<()> {
        self.count += 1;
        if self.count > MAX_FOLDER_FILES {
            return Err(NoteError::Invalid.into());
        }
        let size = std::fs::metadata(path)
            .map(|m| usize::try_from(m.len()).unwrap_or(usize::MAX))
            .map_err(|_| NoteError::Invalid)?;
        if size > MAX_ATTACHMENT {
            return Err(NoteError::Invalid.into());
        }
        let relative = path
            .strip_prefix(self.root)
            .map_err(|_| NoteError::Invalid)?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let data = std::fs::read(path).map_err(|_| NoteError::Storage)?;
        let (one, outcome) = self.app.import_note_files_counted(
            self.vault,
            &[ImportedFile {
                path: relative,
                data,
            }],
        )?;
        self.result.imported += one.imported;
        self.result.skipped += one.skipped;
        Ok(outcome?)
    }
}

/// 导出到所选文件夹下新建的子目录, 从不覆盖那里已有的文件。返回导出到的目录。
async fn export_note_vault(app: &Arc<App>, vault: AppResult<String>) -> AppResult<Value> {
    let vault = vault?;
    let Some(root) = pick_directory(app, app.t("导出笔记库", &[])).await? else {
        return reply("");
    };
    let service = app.blocking(App::note_service).await?;
    let stamp = jiff::ZonedDateTime::now()
        .strftime("%Y%m%d-%H%M%S")
        .to_string();
    let target = root.join(format!("CZL-Notes-{stamp}"));
    timeout(EXPORT_WAIT, service.export(&vault, &target))
        .await
        .unwrap_or(Err(NoteError::Unavailable))?;
    reply(target.to_string_lossy())
}

/// 取链接指向的附件字节。
async fn attachment_bytes(
    service: &Service,
    vault: &str,
    id: &str,
    relative: &str,
) -> AppResult<Vec<u8>> {
    let (data, _) = timeout(ATTACHMENT_WAIT, service.attachment(vault, id, relative))
        .await
        .unwrap_or(Err(NoteError::Unavailable))?;
    Ok(data)
}

/// 跳到 Markdown 笔记, 或安全地打开附件: 可执行文件只在文件夹中选中。
async fn open_note_link(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (vault, id, relative) = (
        string_arg(args, 0)?,
        string_arg(args, 1)?,
        string_arg(args, 2)?,
    );
    let service = app.blocking(App::note_service).await?;
    let e = service.resolve_link(&vault, &id, &relative)?;
    if !e.attachment {
        return reply(e);
    }
    let data = attachment_bytes(&service, &vault, &id, &relative).await?;
    let dir = app.data_dir.join("note-open").join(&e.id);
    let name = e.name.clone();
    app.blocking(move |_| {
        create_private_dir(&dir)?;
        let target = dir.join(&name);
        write_private(&target, &data)?;
        let opened = if dangerous(&name) {
            crate::platform::reveal_path(&target)
        } else {
            crate::platform::open_path(&target)
        };
        opened.map_err(|err| {
            tracing::warn!(%err, "open note attachment");
            AppError::from(NoteError::Unavailable)
        })
    })
    .await?;
    reply(e)
}

/// 校验库内相对链接并按内容 (不按扩展名或远端类型) 认出能内联预览的类型。
async fn preview_note_link(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (vault, id, relative) = (
        string_arg(args, 0)?,
        string_arg(args, 1)?,
        string_arg(args, 2)?,
    );
    let service = app.blocking(App::note_service).await?;
    let entry = service.resolve_link(&vault, &id, &relative)?;
    let mut result = NoteLinkPreview {
        entry,
        preview_type: String::new(),
    };
    if result.entry.directory || !result.entry.attachment {
        return reply(result);
    }
    let data = attachment_bytes(&service, &vault, &id, &relative).await?;
    notes::preview_type(&data).clone_into(&mut result.preview_type);
    reply(result)
}

impl App {
    /// `/czl-note-resource?vault=&note=&path=`: 正文里引用的库内图片与 PDF (Go 的 `serveNoteResource`)。
    /// 只解析库内相对路径, 只放行按内容认出的位图与 PDF, 不放行任何能执行的内容。
    /// 由实现 [`crate::local_http::LocalHttp`] 的一方接到这个路径上。
    pub(crate) async fn serve_note_resource(self: &Arc<Self>, req: &LocalRequest) -> LocalResponse {
        if req.method != "GET" {
            return LocalResponse::empty(405);
        }
        let Ok(service) = self.blocking(App::note_service).await else {
            return plain_error(503, "unavailable");
        };
        let query = |key: &str| {
            url::form_urlencoded::parse(req.query().as_bytes())
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        };
        let Ok((data, _)) = service
            .attachment(&query("vault"), &query("note"), &query("path"))
            .await
        else {
            return plain_error(404, "not found");
        };
        let kind = notes::preview_type(&data);
        if !matches!(
            kind,
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/bmp"
                | "application/pdf"
        ) {
            return plain_error(415, "unsupported");
        }
        if data.len() > MAX_ATTACHMENT {
            return plain_error(413, "too large");
        }
        let headers = [
            ("Content-Length", data.len().to_string()),
            ("Content-Disposition", "inline".to_owned()),
            ("Content-Type", kind.to_owned()),
            ("X-Content-Type-Options", "nosniff".to_owned()),
            ("Cache-Control", "no-store".to_owned()),
            ("Content-Security-Policy", "default-src 'none'".to_owned()),
        ];
        LocalResponse {
            status: 200,
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
            body: data,
        }
    }
}

/// Go `http.Error` 的响应: 纯文本原因加换行。
fn plain_error(status: u16, text: &str) -> LocalResponse {
    let mut resp = LocalResponse::empty(status);
    resp.headers.extend([
        (
            "Content-Type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ),
        ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
    ]);
    resp.body = format!("{text}\n").into_bytes();
    resp
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> AppResult<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|_| NoteError::Storage.into())
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> AppResult<()> {
    std::fs::create_dir_all(path).map_err(|_| NoteError::Storage.into())
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> AppResult<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(data))
        .map_err(|_| NoteError::Storage.into())
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> AppResult<()> {
    std::fs::write(path, data).map_err(|_| NoteError::Storage.into())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::app::testing::TestApp;

    /// 对话框返回固定目录的宿主; 其余能力测试用不到。
    struct Picker(Mutex<Option<PathBuf>>);

    #[async_trait::async_trait]
    impl crate::shell::DesktopHost for Picker {
        fn show_window(&self) {}
        fn quit(&self) {}
        fn reload_window(&self) {}
        fn open_url(&self, _: &str) {}
        fn set_tray_icon(&self, _: Option<Vec<u8>>) {}
        fn set_tray_tooltip(&self, _: &str) {}
        fn set_tray_menu_labels(&self, _: &str, _: &str) {}
        fn set_unread_badge(&self, _: u32) {}
        async fn save_file_dialog(&self, _: FileDialog) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
        async fn open_file_dialog(&self, _: FileDialog) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
        async fn open_files_dialog(&self, _: FileDialog) -> Result<Vec<PathBuf>, DialogError> {
            Ok(Vec::new())
        }
        async fn open_directory_dialog(
            &self,
            _: FileDialog,
        ) -> Result<Option<PathBuf>, DialogError> {
            Ok(self.0.lock().unwrap().clone())
        }
    }

    /// 选不了文件夹的宿主 (Android 原生壳)。
    struct NoFolders;

    #[async_trait::async_trait]
    impl crate::shell::DesktopHost for NoFolders {
        fn show_window(&self) {}
        fn quit(&self) {}
        fn reload_window(&self) {}
        fn open_url(&self, _: &str) {}
        fn set_tray_icon(&self, _: Option<Vec<u8>>) {}
        fn set_tray_tooltip(&self, _: &str) {}
        fn set_tray_menu_labels(&self, _: &str, _: &str) {}
        fn set_unread_badge(&self, _: u32) {}
        async fn save_file_dialog(&self, _: FileDialog) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
        async fn open_file_dialog(&self, _: FileDialog) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
        async fn open_files_dialog(&self, _: FileDialog) -> Result<Vec<PathBuf>, DialogError> {
            Ok(Vec::new())
        }
        async fn open_directory_dialog(
            &self,
            _: FileDialog,
        ) -> Result<Option<PathBuf>, DialogError> {
            Err(DialogError(AppError::new(
                2270,
                "choosing a folder is not supported on Android",
            )))
        }
    }

    /// 宿主给的码原样到界面 (Go 里 `openDirectoryDialog` 的错误直接返回), 没挂宿主时是 2993。
    #[tokio::test]
    async fn dialog_error_keeps_host_code() {
        let t = TestApp::new();
        let err = pick_directory(&t.app, "导出笔记库".to_owned())
            .await
            .unwrap_err();
        assert_eq!(err.code, 2993);
        t.app.set_desktop_host(Arc::new(NoFolders));
        let err = pick_directory(&t.app, "导出笔记库".to_owned())
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "2270 choosing a folder is not supported on Android"
        );
    }

    async fn bound() -> (TestApp, String) {
        let t = super::super::notes_api::notes_app();
        let service = t.app.note_service().unwrap();
        service.set_remote(Some(crate::notes::testing_remote()));
        let v = service.bind("a", "root").await.unwrap();
        (t, v.id)
    }

    #[test]
    fn dangerous_extensions() {
        assert!(dangerous("setup.EXE"));
        assert!(dangerous("a.tar.sh"));
        assert!(!dangerous("photo.png"));
        assert!(!dangerous("Makefile"));
    }

    #[tokio::test]
    async fn attachments_from_clipboard_and_drop() {
        let (t, v) = bound().await;
        let note = t
            .app
            .call(
                "CreateNote",
                vec![
                    serde_json::json!({"vaultId": v, "name": "a.md", "content": "x"}),
                    false.into(),
                ],
            )
            .await
            .unwrap();
        let id = note["id"].as_str().unwrap().to_owned();
        let revision = note["revision"].clone();
        let got = t
            .app
            .call(
                "AddNoteAttachment",
                vec![
                    v.clone().into(),
                    id.clone().into(),
                    revision.clone(),
                    "图.png".into(),
                    STANDARD.encode(b"\x89PNG\r\n\x1a\nrest").into(),
                ],
            )
            .await
            .unwrap();
        assert!(got["markdown"].as_str().unwrap().contains(".png"), "{got}");
        assert!(got["relativePath"].is_string() && got["entry"]["attachment"] == true);
        let err = t
            .app
            .call(
                "AddNoteAttachment",
                vec![
                    v.clone().into(),
                    id.clone().into(),
                    revision.clone(),
                    "a.png".into(),
                    "!!".into(),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2203);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("报告.txt");
        std::fs::write(&file, b"hello").unwrap();
        let got = t
            .app
            .call(
                "AttachNotePaths",
                vec![
                    v.clone().into(),
                    id.clone().into(),
                    revision.clone(),
                    serde_json::json!([file.to_string_lossy()]),
                ],
            )
            .await
            .unwrap();
        assert_eq!(got.as_array().unwrap().len(), 1, "{got}");
        // 目录与不存在的路径都不收。
        for bad in [dir.path().to_path_buf(), dir.path().join("missing")] {
            let err = t
                .app
                .call(
                    "AttachNotePaths",
                    vec![
                        v.clone().into(),
                        id.clone().into(),
                        revision.clone(),
                        serde_json::json!([bad.to_string_lossy()]),
                    ],
                )
                .await
                .unwrap_err();
            assert_eq!(err.code, 2203);
        }
        // 预览按内容认类型, 只认能内联显示的类型。
        let preview = t
            .app
            .call(
                "PreviewNoteLink",
                vec![
                    v.clone().into(),
                    id.clone().into(),
                    got[0]["relativePath"].clone(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            preview["previewType"], "application/octet-stream",
            "{preview}"
        );
        assert!(
            preview["entry"]["name"]
                .as_str()
                .unwrap()
                .starts_with("报告")
        );
    }

    #[tokio::test]
    async fn import_and_export_with_dialogs() {
        let (t, v) = bound().await;
        // 没有宿主时对话框打不开。
        let err = t
            .app
            .call("ImportNoteFolder", vec![v.clone().into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2993);
        let picker = Arc::new(Picker(Mutex::new(None)));
        t.app.set_desktop_host(picker.clone());
        // 取消: 零值。
        assert_eq!(
            t.app
                .call("ImportNoteFolder", vec![v.clone().into()])
                .await
                .unwrap(),
            serde_json::json!({"imported": 0, "skipped": 0, "savedLocally": false})
        );
        assert_eq!(
            t.app
                .call("ExportNoteVault", vec![v.clone().into()])
                .await
                .unwrap(),
            serde_json::json!("")
        );

        let src = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("公司/assets")).unwrap();
        std::fs::create_dir_all(src.path().join(".obsidian")).unwrap();
        std::fs::write(src.path().join(".obsidian/app.json"), b"{}").unwrap();
        std::fs::write(src.path().join(".DS_Store"), b"x").unwrap();
        std::fs::write(src.path().join("公司/资料.md"), "![图](assets/图.png)\n").unwrap();
        std::fs::write(src.path().join("公司/assets/图.png"), b"image bytes").unwrap();
        *picker.0.lock().unwrap() = Some(src.path().to_path_buf());
        let got = t
            .app
            .call("ImportNoteFolder", vec![v.clone().into()])
            .await
            .unwrap();
        assert_eq!(
            got,
            serde_json::json!({"imported": 2, "skipped": 1, "savedLocally": true})
        );
        // 同样的内容再导一次全部跳过; 改了内容的同名文件中途报冲突。
        std::fs::write(src.path().join("公司/资料.md"), "changed\n").unwrap();
        let err = t
            .app
            .call("ImportNoteFolder", vec![v.clone().into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2202);

        let out = tempfile::tempdir().unwrap();
        *picker.0.lock().unwrap() = Some(out.path().to_path_buf());
        let target = t
            .app
            .call("ExportNoteVault", vec![v.clone().into()])
            .await
            .unwrap();
        let target = PathBuf::from(target.as_str().unwrap());
        assert!(target.starts_with(out.path()));
        assert!(target.join("公司").join("资料.md").exists(), "{target:?}");
    }

    /// 导入字节: 中途失败时 `import_note_files_counted` 仍给出已导入数。
    #[tokio::test]
    async fn import_files_counts_before_failure() {
        let (t, v) = bound().await;
        let files = vec![
            ImportedFile {
                path: "a.md".into(),
                data: b"a".to_vec(),
            },
            ImportedFile {
                path: "../b.md".into(),
                data: b"b".to_vec(),
            },
        ];
        let (result, outcome) = t.app.import_note_files_counted(&v, &files).unwrap();
        assert_eq!(result.imported, 1);
        assert_eq!(outcome, Err(NoteError::Invalid));
        let got = t
            .app
            .call(
                "ImportNoteFiles",
                vec![
                    v.clone().into(),
                    serde_json::json!([{"path": "c.md", "data": STANDARD.encode("c")}]),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            got,
            serde_json::json!({"imported": 1, "skipped": 0, "savedLocally": true})
        );
    }

    #[tokio::test]
    async fn note_resource_serves_only_safe_images() {
        let (t, v) = bound().await;
        let service = t.app.note_service().unwrap();
        service
            .import(
                &v,
                &[
                    ImportedFile {
                        path: "n.md".into(),
                        data: b"![](p.png)".to_vec(),
                    },
                    ImportedFile {
                        path: "p.png".into(),
                        data: b"\x89PNG\r\n\x1a\nrest".to_vec(),
                    },
                    ImportedFile {
                        path: "x.html".into(),
                        data: b"<html><script></script>".to_vec(),
                    },
                ],
            )
            .unwrap();
        let note = service
            .list(&v, "", "", false)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "n.md")
            .unwrap();
        let req = |path: &str, method: &str| LocalRequest {
            method: method.into(),
            path_and_query: format!("/czl-note-resource?vault={v}&note={}&path={path}", note.id),
            headers: Vec::new(),
        };
        let ok = t.app.serve_note_resource(&req("p.png", "GET")).await;
        assert_eq!(ok.status, 200);
        assert!(
            ok.headers
                .contains(&("Content-Type".into(), "image/png".into()))
        );
        assert_eq!(
            t.app
                .serve_note_resource(&req("x.html", "GET"))
                .await
                .status,
            415
        );
        assert_eq!(
            t.app
                .serve_note_resource(&req("none.png", "GET"))
                .await
                .status,
            404
        );
        assert_eq!(
            t.app
                .serve_note_resource(&req("p.png", "POST"))
                .await
                .status,
            405
        );
        // 指向笔记本身 (Markdown) 的链接只是跳转, 不打开任何程序。
        let got = t
            .app
            .call(
                "OpenNoteLink",
                vec![v.clone().into(), note.id.clone().into(), "n.md".into()],
            )
            .await
            .unwrap();
        assert_eq!(got["id"], note.id);
    }
}
