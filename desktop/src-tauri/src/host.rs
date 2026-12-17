//! 壳的共享状态与提供给内核的宿主能力 ([`DesktopHost`])。

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use czlmail_core::{
    local_http::LocalHttp,
    shell::{DesktopHost, DialogError, FileDialog, ShellHooks},
};
use tauri::{AppHandle, Manager, Wry};

use crate::{tray::Tray, watchdog::Watchdog, window, window_state::WindowMemory};

/// 壳的状态, 经 `app.manage` 共享; 克隆只是多一份引用。
#[derive(Clone)]
pub(crate) struct Shell {
    inner: Arc<Inner>,
}

struct Inner {
    handle: AppHandle<Wry>,
    memory: Arc<WindowMemory>,
    watchdog: Arc<Watchdog>,
    tray: Tray,
    hooks: Arc<dyn ShellHooks>,
    local: Arc<dyn LocalHttp>,
    drop_root: PathBuf,
    /// 开机自启 (`--background`) 时窗口留在托盘, 页面加载完也不显示。
    start_hidden: bool,
    /// 主页面第一次加载完之后为真。
    loaded: AtomicBool,
}

pub(crate) struct ShellParts {
    pub(crate) memory: Arc<WindowMemory>,
    pub(crate) watchdog: Arc<Watchdog>,
    pub(crate) hooks: Arc<dyn ShellHooks>,
    pub(crate) local: Arc<dyn LocalHttp>,
    pub(crate) drop_root: PathBuf,
    pub(crate) start_hidden: bool,
}

impl Shell {
    pub(crate) fn new(handle: AppHandle<Wry>, parts: ShellParts) -> Self {
        Self {
            inner: Arc::new(Inner {
                handle,
                memory: parts.memory,
                watchdog: parts.watchdog,
                tray: Tray::default(),
                hooks: parts.hooks,
                local: parts.local,
                drop_root: parts.drop_root,
                start_hidden: parts.start_hidden,
                loaded: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn window_memory(&self) -> &Arc<WindowMemory> {
        &self.inner.memory
    }

    pub(crate) fn watchdog(&self) -> &Arc<Watchdog> {
        &self.inner.watchdog
    }

    pub(crate) fn tray(&self) -> &Tray {
        &self.inner.tray
    }

    pub(crate) fn hooks(&self) -> &Arc<dyn ShellHooks> {
        &self.inner.hooks
    }

    pub(crate) fn local(&self) -> Arc<dyn LocalHttp> {
        Arc::clone(&self.inner.local)
    }

    pub(crate) fn drop_root(&self) -> &std::path::Path {
        &self.inner.drop_root
    }

    pub(crate) fn start_hidden(&self) -> bool {
        self.inner.start_hidden
    }

    /// 第一次调用返回真, 之后都是假。
    pub(crate) fn first_page_load(&self) -> bool {
        !self.inner.loaded.swap(true, Ordering::SeqCst)
    }

    fn main_window(&self) -> Option<tauri::WebviewWindow<Wry>> {
        self.inner.handle.get_webview_window(window::LABEL)
    }

    /// 对话框挂在哪个窗口上: 用户正在用的那个 (弹出的写信窗口里加附件时是它), 否则主窗口。
    fn dialog_parent(&self) -> Option<tauri::WebviewWindow<Wry>> {
        self.inner
            .handle
            .webview_windows()
            .into_values()
            .find(|w| window::is_popout(w.label()) && w.is_focused().unwrap_or(false))
            .or_else(|| self.main_window())
    }

    /// 文件对话框: 挂在用户正在用的窗口上 (模态)。用户取消时为 `None`。
    fn dialog(&self, dialog: &FileDialog) -> rfd::AsyncFileDialog {
        let mut builder = rfd::AsyncFileDialog::new().set_title(&dialog.title);
        if !dialog.default_filename.is_empty() {
            builder = builder.set_file_name(&dialog.default_filename);
        }
        for filter in &dialog.filters {
            let extensions = filter.extensions();
            if !extensions.is_empty() {
                builder = builder.add_filter(&filter.name, &extensions);
            }
        }
        if let Some(window) = self.dialog_parent() {
            builder = builder.set_parent(&window);
        }
        builder
    }
}

#[async_trait::async_trait]
impl DesktopHost for Shell {
    fn show_window(&self) {
        window::show(&self.inner.handle);
    }

    fn quit(&self) {
        self.inner.handle.exit(0);
    }

    fn reload_window(&self) {
        window::reload(&self.inner.handle);
    }

    fn open_url(&self, url: &str) {
        // Windows 上 ShellExecute 这个地址, 不经命令行解释器 (同 Go 版的 pkg/browser)。
        if let Err(err) = open::that_detached(url) {
            tracing::warn!(%err, "open url");
        }
    }

    fn set_tray_icon(&self, icon: Option<Vec<u8>>) {
        self.inner
            .tray
            .set_icon(&self.inner.handle, icon.as_deref());
    }

    fn set_tray_tooltip(&self, text: &str) {
        self.inner.tray.set_tooltip(text);
    }

    fn set_tray_menu_labels(&self, open: &str, quit: &str) {
        self.inner.tray.set_labels(open, quit);
    }

    fn set_unread_badge(&self, count: u32) {
        self.inner
            .tray
            .set_unread(self.main_window().as_ref(), count);
    }

    async fn save_file_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>, DialogError> {
        let picked = self.dialog(&dialog).save_file().await;
        Ok(picked.map(|file| file.path().to_path_buf()))
    }

    async fn open_file_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>, DialogError> {
        let picked = self.dialog(&dialog).pick_file().await;
        Ok(picked.map(|file| file.path().to_path_buf()))
    }

    async fn open_files_dialog(&self, dialog: FileDialog) -> Result<Vec<PathBuf>, DialogError> {
        let picked = self.dialog(&dialog).pick_files().await;
        Ok(picked
            .unwrap_or_default()
            .into_iter()
            .map(|file| file.path().to_path_buf())
            .collect())
    }

    async fn open_directory_dialog(
        &self,
        dialog: FileDialog,
    ) -> Result<Option<PathBuf>, DialogError> {
        let picked = self.dialog(&dialog).pick_folder().await;
        Ok(picked.map(|file| file.path().to_path_buf()))
    }
}
