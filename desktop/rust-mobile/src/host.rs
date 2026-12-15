//! 移动端的宿主能力, 经宿主请求交给原生壳 (Go 版 `host_mobile.go`、`host_ios.go`、`host_android.go`、
//! `mobile_core.go` 里登记的 notify / auth / platform 回调)。
//!
//! 内核只认桌面壳的 [`DesktopHost`]: 这里按同一套 trait 实现, 托盘、窗口、退出在手机上都不做事,
//! 未读数换成应用图标角标 (`badge`), 文件对话框换成系统选择器 (`pickFiles`), 保存不弹对话框。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use czlmail_core::AppError;
use czlmail_core::auth::Browser;
use czlmail_core::shell::{DesktopHost, DialogError, FileDialog, FileFilter};
use serde::Serialize;
use serde_json::{Value, json};

use crate::bridge::{Bridge, HostError};

/// 手机上的宿主 (Go 版 `host_mobile.go` 的 App 方法)。
pub(crate) struct MobileHost {
    bridge: &'static Bridge,
}

impl MobileHost {
    pub(crate) fn new(bridge: &'static Bridge) -> Self {
        Self { bridge }
    }

    /// 让原生壳弹文件选择器。原生壳把选中的文件复制进本程序沙箱后返回路径 ——
    /// 选择器给的是安全作用域 URL / content://, 内核直接读不了。
    async fn pick(
        &self,
        dialog: &FileDialog,
        multiple: bool,
        directory: bool,
    ) -> Result<Vec<PathBuf>, DialogError> {
        let raw = self
            .bridge
            .request("pickFiles", &PickFiles::new(dialog, multiple, directory))
            .await
            .map_err(|err| dialog_failed("pick files", err))?;
        // 取消时原生壳答复空数组 (或 null)。
        if raw.is_null() {
            return Ok(Vec::new());
        }
        let paths: Vec<String> = serde_json::from_value(raw).map_err(|err| {
            tracing::warn!(%err, "decode picked files");
            DialogError(AppError::new(2263, "decode picked files"))
        })?;
        Ok(paths.into_iter().map(PathBuf::from).collect())
    }

    /// 保存到用户能找到的目录: iOS 为「文稿」(文件 App 里可见), Android 为原生壳给出的「下载/CZL Mail」。
    /// 失败时同 Go 报 2264 (原生壳的原因只进日志)。
    async fn save_dir(&self) -> Result<PathBuf, DialogError> {
        let fail = |what: &str| DialogError(AppError::new(2264, format!("{what} save dir")));
        let dir = if cfg!(target_os = "ios") {
            ios_documents_dir().ok_or_else(|| fail("locate"))?
        } else {
            let raw = self.bridge.request("saveDir", &json!({})).await;
            match raw {
                Ok(Value::String(dir)) if !dir.is_empty() => PathBuf::from(dir),
                Ok(_) => return Err(fail("decode")),
                Err(err) => {
                    tracing::warn!(%err, "locate save dir");
                    return Err(fail("locate"));
                }
            }
        };
        create_private_dir(&dir).map_err(|err| {
            tracing::warn!(%err, "create save dir");
            fail("create")
        })?;
        Ok(dir)
    }
}

/// `pickFiles` 请求 (字段与 Go 版相同; 原生壳只看 `pattern` 里的扩展名)。
#[derive(Serialize)]
struct PickFiles<'a> {
    title: &'a str,
    filters: &'a [FileFilter],
    multiple: bool,
    directory: bool,
}

impl<'a> PickFiles<'a> {
    fn new(dialog: &'a FileDialog, multiple: bool, directory: bool) -> Self {
        Self {
            title: &dialog.title,
            filters: &dialog.filters,
            multiple,
            directory,
        }
    }
}

/// 原生壳的报错原样交给界面 (同 Go: `hostRequest` 的错误直接返回)。
fn dialog_failed(what: &str, err: HostError) -> DialogError {
    tracing::warn!(%err, code = err.code(), "{what}");
    DialogError(err.into())
}

/// iOS 的「文稿」目录: Info.plist 开了文件共享, 文件 App 里可见。
fn ios_documents_dir() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join("Documents"))
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// `path` 已存在时返回 "名 (2).扩展名" 这类不冲突的路径 (Go 版 `uniquePath`)。
pub(crate) fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    (2u64..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

/// 保存对话框给的默认文件名只取最后一段, 空时为 `untitled` (Go 版 `saveFileDialog`)。
fn save_name(dialog: &FileDialog) -> String {
    Path::new(&dialog.default_filename)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "untitled".to_owned())
}

#[async_trait::async_trait]
impl DesktopHost for MobileHost {
    /// 手机上的窗口由系统管理。
    fn show_window(&self) {}

    /// 程序的生命周期由系统管理 (Go 版 `quit` 在移动端不做事)。
    fn quit(&self) {}

    fn reload_window(&self) {}

    fn open_url(&self, url: &str) {
        self.bridge.fire("openURL", &json!({ "url": url }));
    }

    // 手机上没有托盘; 未读数画在应用图标角标上 (`set_unread_badge`)。
    fn set_tray_icon(&self, _icon: Option<Vec<u8>>) {}

    fn set_tray_tooltip(&self, _text: &str) {}

    fn set_tray_menu_labels(&self, _open: &str, _quit: &str) {}

    fn set_unread_badge(&self, count: u32) {
        self.bridge.fire("badge", &json!({ "count": count }));
    }

    /// 移动端不弹保存对话框: 直接落到用户能找到的目录, 重名时加序号。
    /// 调用方写完文件后照常返回路径, 界面据此提示保存位置。
    async fn save_file_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>, DialogError> {
        let dir = self.save_dir().await?;
        Ok(Some(unique_path(&dir.join(save_name(&dialog)))))
    }

    async fn open_file_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>, DialogError> {
        Ok(self.pick(&dialog, false, false).await?.into_iter().next())
    }

    async fn open_files_dialog(&self, dialog: FileDialog) -> Result<Vec<PathBuf>, DialogError> {
        self.pick(&dialog, true, false).await
    }

    /// iOS 可以选文件夹 (原生壳保持安全作用域访问); Android 的目录选择只给 content:// 树,
    /// 内核读不了里面的文件, 不支持 (Go 版报 2270)。
    async fn open_directory_dialog(
        &self,
        dialog: FileDialog,
    ) -> Result<Option<PathBuf>, DialogError> {
        if !cfg!(target_os = "ios") {
            return Err(DialogError(AppError::new(
                2270,
                "choosing a folder is not supported on Android",
            )));
        }
        Ok(self.pick(&dialog, false, true).await?.into_iter().next())
    }
}

/// 浏览器授权 (Go 版 `auth.OpenBrowser` / `auth.CloseBrowser` / `auth.ReturnURL`)。
///
/// - iOS: 授权页开在应用内的 `ASWebAuthenticationSession`, 内核拿到回环回调后关掉它。
///   不能跳 Safari: 程序被挂起后回环端口收不到回调。
/// - Android: 授权页开在系统浏览器, 回环页 302 到 `czlmail://signin` 把本程序带回前台。
pub(crate) struct MobileBrowser {
    bridge: &'static Bridge,
}

impl MobileBrowser {
    pub(crate) fn new(bridge: &'static Bridge) -> Self {
        Self { bridge }
    }
}

impl Browser for MobileBrowser {
    fn open(&self, url: &str) -> std::io::Result<()> {
        self.bridge
            .request_blocking("authSession", &json!({ "url": url }))
            .map(drop)
            .map_err(std::io::Error::other)
    }

    fn close(&self) {
        self.bridge.fire("authSessionClose", &json!({}));
    }

    fn return_url(&self) -> Option<String> {
        cfg!(target_os = "android").then(|| "czlmail://signin".to_owned())
    }
}

/// 发通知交给原生壳 (Go 版 `notify.SetPoster`)。不等结果: 发不出去只记日志 ——
/// 用户可能在系统设置里关掉了通知, 那是他的选择。
pub(crate) fn post_notification(bridge: &'static Bridge, title: &str, body: &str, action_id: &str) {
    bridge.fire(
        "notify",
        &json!({ "title": title, "body": body, "actionId": action_id }),
    );
}

/// 用原生壳打开文件 (Go 版 `platform.Opener`): iOS 用 QuickLook / 分享面板, Android 经 FileProvider 交给系统程序。
pub(crate) fn open_path(bridge: &'static Bridge, path: &Path, reveal: bool) -> std::io::Result<()> {
    bridge
        .request_blocking(
            "openPath",
            &json!({ "path": path.to_string_lossy(), "reveal": reveal }),
        )
        .map(drop)
        .map_err(std::io::Error::other)
}

/// 内核自己组织的宿主请求 (日程提醒登记、iOS 推送、界面语言、Android 安装更新, 见内核 `app/mobile.rs`)
/// 落到同一个通道上。原生壳的 `<码> <英文>` 原样变成 [`AppError`]。
pub(crate) struct NativeRequests {
    bridge: &'static Bridge,
}

impl NativeRequests {
    pub(crate) fn new(bridge: &'static Bridge) -> Self {
        Self { bridge }
    }
}

#[async_trait::async_trait]
impl czlmail_core::NativeHost for NativeRequests {
    async fn request(&self, kind: &str, payload: Value) -> Result<Value, AppError> {
        self.bridge
            .request(kind, &payload)
            .await
            .map_err(AppError::from)
    }
}

/// 宿主能力打包: 启动时登记进内核。
pub(crate) fn desktop_host(bridge: &'static Bridge) -> Arc<MobileHost> {
    Arc::new(MobileHost::new(bridge))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::bridge::tests::bridge_with;

    #[test]
    fn unique_path_appends_counter() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a.eml");
        assert_eq!(unique_path(&first), first);
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(unique_path(&first), dir.path().join("a (2).eml"));
        std::fs::write(dir.path().join("a (2).eml"), b"x").unwrap();
        assert_eq!(unique_path(&first), dir.path().join("a (3).eml"));
        let bare = dir.path().join("notes");
        std::fs::write(&bare, b"x").unwrap();
        assert_eq!(unique_path(&bare), dir.path().join("notes (2)"));
    }

    #[test]
    fn save_name_takes_base_or_untitled() {
        let mut d = FileDialog::default();
        assert_eq!(save_name(&d), "untitled");
        d.default_filename = "../x/报告.pdf".to_owned();
        assert_eq!(save_name(&d), "报告.pdf");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pick_files_request_matches_go() {
        let (bridge, rec) = bridge_with(&[("pickFiles", r#"{"result":["/c/a.eml","/c/b.zip"]}"#)]);
        let host = MobileHost::new(bridge);
        let dialog = FileDialog {
            title: "导入".to_owned(),
            default_filename: String::new(),
            filters: vec![FileFilter {
                name: "Mail".to_owned(),
                pattern: "*.eml;*.zip".to_owned(),
            }],
        };
        let paths = host.open_files_dialog(dialog.clone()).await.unwrap();
        assert_eq!(
            paths,
            vec![PathBuf::from("/c/a.eml"), PathBuf::from("/c/b.zip")]
        );
        let requests = rec.requests.lock().unwrap().clone();
        let payload: Value = serde_json::from_str(&requests[0].2).unwrap();
        assert_eq!(
            payload,
            json!({"title":"导入","filters":[{"name":"Mail","pattern":"*.eml;*.zip"}],"multiple":true,"directory":false})
        );
        let one = host.open_file_dialog(dialog).await.unwrap();
        assert_eq!(one, Some(PathBuf::from("/c/a.eml")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_pick_is_empty() {
        let (bridge, _rec) = bridge_with(&[("pickFiles", r#"{"result":null}"#)]);
        let host = MobileHost::new(bridge);
        assert_eq!(
            host.open_file_dialog(FileDialog::default()).await.unwrap(),
            None
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_pick_is_dialog_error() {
        let (bridge, _rec) =
            bridge_with(&[("pickFiles", r#"{"error":"2267 file picker unavailable"}"#)]);
        let host = MobileHost::new(bridge);
        let err = host
            .open_file_dialog(FileDialog::default())
            .await
            .unwrap_err();
        // 原生壳的码原样到界面 (Go 版同样直接返回 hostRequest 的错误)。
        assert_eq!(
            AppError::from(err).to_string(),
            "2267 file picker unavailable"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unreadable_pick_is_2263() {
        let (bridge, _rec) = bridge_with(&[("pickFiles", r#"{"result":{"a":1}}"#)]);
        let host = MobileHost::new(bridge);
        let err = host
            .open_files_dialog(FileDialog::default())
            .await
            .unwrap_err();
        assert_eq!(err.0.code, 2263);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn native_requests_keep_codes() {
        use czlmail_core::NativeHost;
        let (bridge, rec) = bridge_with(&[
            (
                "scheduleReminders",
                r#"{"error":"2272 schedule reminders: full"}"#,
            ),
            ("pushDecrypt", r#"{"result":"plain"}"#),
        ]);
        let native = NativeRequests::new(bridge);
        let err = native
            .request("scheduleReminders", json!({"items": []}))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "2272 schedule reminders: full");
        let out = native
            .request("pushDecrypt", json!({"body": "x", "signIn": ""}))
            .await
            .unwrap();
        assert_eq!(out, json!("plain"));
        let requests = rec.requests.lock().unwrap().clone();
        assert_eq!(requests[0].2, r#"{"items":[]}"#);
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn save_goes_to_native_save_dir() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("CZL Mail");
        let reply = json!({ "result": target.to_string_lossy() }).to_string();
        let (bridge, _rec) = bridge_with(&[("saveDir", &reply)]);
        let host = MobileHost::new(bridge);
        let dialog = FileDialog {
            default_filename: "a.eml".to_owned(),
            ..FileDialog::default()
        };
        let path = host.save_file_dialog(dialog).await.unwrap();
        assert_eq!(path, Some(target.join("a.eml")));
        assert!(target.is_dir());
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn save_dir_failure_is_2264() {
        let (bridge, _rec) = bridge_with(&[("saveDir", r#"{"error":"2266 nope"}"#)]);
        let host = MobileHost::new(bridge);
        let err = host
            .save_file_dialog(FileDialog::default())
            .await
            .unwrap_err();
        assert_eq!(err.0.code, 2264);
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn directory_dialog_unsupported_on_android() {
        let (bridge, rec) = bridge_with(&[]);
        let host = MobileHost::new(bridge);
        let err = host
            .open_directory_dialog(FileDialog::default())
            .await
            .unwrap_err();
        assert_eq!(err.0.code, 2270);
        assert!(rec.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn badge_and_links_do_not_wait() {
        let (bridge, rec) = bridge_with(&[]);
        let host = MobileHost::new(bridge);
        host.set_unread_badge(3);
        host.open_url("https://example.com");
        post_notification(bridge, "t", "b", "a/1");
        let requests = rec.requests.lock().unwrap().clone();
        let kinds: Vec<_> = requests.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(kinds, ["badge", "openURL", "notify"]);
        assert_eq!(requests[0].2, r#"{"count":3}"#);
        let notify: Value = serde_json::from_str(&requests[2].2).unwrap();
        assert_eq!(notify, json!({"title":"t","body":"b","actionId":"a/1"}));
    }

    #[test]
    fn browser_waits_for_auth_session() {
        let (bridge, rec) = bridge_with(&[("authSession", "{}")]);
        let browser = MobileBrowser::new(bridge);
        browser.open("https://idp.example/authorize").unwrap();
        browser.close();
        let kinds: Vec<_> = rec
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.1.clone())
            .collect();
        assert_eq!(kinds, ["authSession", "authSessionClose"]);
        assert_eq!(browser.return_url().is_some(), cfg!(target_os = "android"));
    }

    #[test]
    fn open_path_reports_native_error() {
        let (bridge, _rec) =
            bridge_with(&[("openPath", r#"{"error":"2268 cannot present file"}"#)]);
        let err = open_path(bridge, Path::new("/tmp/a.pdf"), false).unwrap_err();
        assert!(err.to_string().contains("2268"));
    }
}
