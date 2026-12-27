//! 把内核落地好的本地文件从窗口里拖出去 (附件拖到资源管理器的文件夹、桌面)。
//!
//! 界面在附件上开始拖动时调 `DragAttachment`: 内核先确保附件已下载并给出它在附件目录里的路径
//! (路径不由界面给), 这里再在界面线程上交给系统开始真正的拖动 (`czlmail_platform_ffi::drag`)。
//! 目前只有 Windows; 别的平台界面不提供拖出。

use std::path::PathBuf;

use tauri::WebviewWindow;

/// 拖出失败时回给界面的文本 (与内核错误同样是 `<码> <英文>`, 用内核的「内部任务失败」)。
pub(crate) const FAILED: &str = "2996 internal task failed";

/// 从 `window` 拖出文件, 用户放下或取消后返回; 返回值表示文件是否被放到了某处。
#[cfg(windows)]
pub(crate) async fn drag_file(window: &WebviewWindow, path: PathBuf) -> Result<bool, String> {
    let hwnd = window.hwnd().map_err(|err| {
        tracing::warn!(%err, "drag file: window handle");
        FAILED.to_owned()
    })?;
    let hwnd = hwnd.0 as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    // 拖动要在窗口的界面线程上跑 (OLE 的 STA), 系统在里面跑自己的消息循环直到放下。
    window
        .run_on_main_thread(move || {
            let _ = tx.send(czlmail_platform_ffi::drag::drag_file(hwnd, &path));
        })
        .map_err(|err| {
            tracing::warn!(%err, "drag file: main thread");
            FAILED.to_owned()
        })?;
    let result = tauri::async_runtime::spawn_blocking(move || rx.recv())
        .await
        .map_err(|err| {
            tracing::warn!(%err, "drag file: wait");
            FAILED.to_owned()
        })?
        .map_err(|_| FAILED.to_owned())?;
    result.map_err(|err| {
        tracing::warn!(%err, "drag file");
        FAILED.to_owned()
    })
}

#[cfg(not(windows))]
pub(crate) async fn drag_file(_window: &WebviewWindow, _path: PathBuf) -> Result<bool, String> {
    Ok(false)
}
