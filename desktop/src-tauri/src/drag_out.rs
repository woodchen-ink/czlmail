//! 把内核落地好的本地文件从窗口里拖出去 (附件拖到资源管理器的文件夹、桌面)。
//!
//! 界面在附件上开始拖动时调 `DragAttachment`: 内核先确保附件已下载并给出它在附件目录里的路径
//! (路径不由界面给), 下载期间一直盯着鼠标主按键 ([`Hold`]),
//! 没松开过才在界面线程上交给系统开始真正的拖动 (`czlmail_platform_ffi::drag`)。
//! 目前只有 Windows; 别的平台界面不提供拖出。

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tauri::WebviewWindow;

/// 拖出失败时回给界面的文本 (与内核错误同样是 `<码> <英文>`, 用内核的「内部任务失败」)。
pub(crate) const FAILED: &str = "2996 internal task failed";

/// 一次拖出的结果, 按名字交给界面 (`lib/attachment-drag.ts`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// 放到了某处。
    Dropped,
    /// 用户按 Esc 或放在了不接收文件的地方。
    Cancelled,
    /// 文件准备好之前鼠标已经松开, 没有开始拖动; 文件已在本地, 再拖一次马上就能开始。
    Released,
}

impl Outcome {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Dropped => "dropped",
            Self::Cancelled => "cancelled",
            Self::Released => "released",
        }
    }
}

/// 查一次按键的间隔: 比人松开再按下快得多, 不会漏掉中间的松开。
const POLL: Duration = Duration::from_millis(15);

/// 盯着鼠标主按键, 记下它有没有松开过。
///
/// 只在下载完那一刻看按键是否按着不够: 用户可能早就松手, 正按着鼠标选文字或拖滚动条,
/// 这时开始拖动会把文件放到他松手的地方。
pub(crate) struct Hold {
    released: Arc<AtomicBool>,
}

impl Hold {
    /// 开始盯着; 界面说已经松开 (`held` 为假) 时直接算松开过。
    pub(crate) fn start(held: bool) -> Self {
        Self::watch(held, button_down)
    }

    fn watch(held: bool, down: impl Fn() -> bool + Send + 'static) -> Self {
        let released = Arc::new(AtomicBool::new(!held));
        // 只在按着期间轮询; Hold 丢弃后弱引用失效, 线程随即结束。
        let weak = Arc::downgrade(&released);
        if held {
            std::thread::spawn(move || {
                while let Some(flag) = weak.upgrade() {
                    if !down() {
                        flag.store(true, Ordering::Release);
                        return;
                    }
                    drop(flag);
                    std::thread::sleep(POLL);
                }
            });
        }
        Self { released }
    }

    pub(crate) fn released(&self) -> bool {
        self.released.load(Ordering::Acquire)
    }
}

#[cfg(windows)]
fn button_down() -> bool {
    czlmail_platform_ffi::drag::primary_button_down()
}

#[cfg(not(windows))]
fn button_down() -> bool {
    false
}

/// 从 `window` 拖出文件, 用户放下或取消后返回。`hold` 从准备文件之前就开始盯着按键。
#[cfg(windows)]
pub(crate) async fn drag_file(
    window: &WebviewWindow,
    path: PathBuf,
    hold: Hold,
) -> Result<Outcome, String> {
    let hwnd = window.hwnd().map_err(|err| {
        tracing::warn!(%err, "drag file: window handle");
        FAILED.to_owned()
    })?;
    let hwnd = hwnd.0 as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    // 拖动要在窗口的界面线程上跑 (OLE 的 STA), 系统在里面跑自己的消息循环直到放下。
    window
        .run_on_main_thread(move || {
            let result = if hold.released() {
                Ok(None)
            } else {
                czlmail_platform_ffi::drag::drag_file(hwnd, &path)
            };
            let _ = tx.send(result);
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
    match result {
        Ok(Some(true)) => Ok(Outcome::Dropped),
        Ok(Some(false)) => Ok(Outcome::Cancelled),
        Ok(None) => Ok(Outcome::Released),
        Err(err) => {
            tracing::warn!(%err, "drag file");
            Err(FAILED.to_owned())
        }
    }
}

#[cfg(not(windows))]
pub(crate) async fn drag_file(
    _window: &WebviewWindow,
    _path: PathBuf,
    hold: Hold,
) -> Result<Outcome, String> {
    Ok(if hold.released() {
        Outcome::Released
    } else {
        Outcome::Cancelled
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 松开过一次就算松开, 之后又按下也不改变。
    #[test]
    fn hold_remembers_release() {
        let down = Arc::new(AtomicBool::new(true));
        let seen = Arc::clone(&down);
        let hold = Hold::watch(true, move || seen.load(Ordering::Acquire));
        std::thread::sleep(POLL * 4);
        assert!(!hold.released());
        down.store(false, Ordering::Release);
        for _ in 0..200 {
            if hold.released() {
                break;
            }
            std::thread::sleep(POLL);
        }
        down.store(true, Ordering::Release);
        std::thread::sleep(POLL * 4);
        assert!(hold.released());
        assert!(Hold::watch(false, || true).released());
    }
}
