//! 由宿主发通知 (macOS 的 Tauri 壳、iOS / Android 的原生壳): 内核只把通知交出去,
//! 用户点开时宿主调 [`activated`] 把 ActionID 送回来。
//!
//! Go 版在 macOS 上用 Wails 自带的 UNUserNotificationCenter 封装 (通知归属本应用、点击能回调),
//! 内核不依赖窗口框架, 这件事改由宿主登记 [`set_poster`] 来做。宿主没登记时 (直接运行包内的二进制、
//! 宿主还没实现) 退回 osascript —— 那条路径的通知挂在「脚本编辑器」名下, 点击也不会回到本应用, 只当兜底。
//! 移动端没有兜底, 没登记时报 [`NotifyError::NotRegistered`]。
//!
//! 本机 (Windows) 编译不到这个文件, 只经静态审读。

use std::sync::{Arc, LazyLock, RwLock};

use super::error::NotifyError;
use super::{ActivationSlot, App, Callback, Notification};

/// 宿主发送通知的实现。
pub type Poster = Arc<
    dyn Fn(&Notification) -> Result<(), Box<dyn std::error::Error + Send + Sync>> + Send + Sync,
>;

static POSTER: RwLock<Option<Poster>> = RwLock::new(None);
static ACTIVATED: LazyLock<ActivationSlot> = LazyLock::new(ActivationSlot::default);

/// 宿主在启动时登记发送通知的原生实现。
pub fn set_poster(poster: Poster) {
    if let Ok(mut slot) = POSTER.write() {
        *slot = Some(poster);
    }
}

/// 宿主在用户点开通知时调用。
pub fn activated(action_id: &str) {
    ACTIVATED.fire(action_id);
}

pub(super) struct Platform;

impl Platform {
    pub(super) fn new(_app: &App) -> Result<Self, NotifyError> {
        Ok(Self)
    }

    pub(super) fn notify(&self, n: &Notification) -> Result<(), NotifyError> {
        let poster = POSTER.read().ok().and_then(|p| p.clone());
        match poster {
            Some(post) => post(n).map_err(NotifyError::Display),
            None => fallback(n),
        }
    }

    pub(super) fn on_activated(&self, f: Callback) {
        ACTIVATED.set(f);
    }
}

#[cfg(target_os = "macos")]
fn fallback(n: &Notification) -> Result<(), NotifyError> {
    let script = format!(
        "display notification {} with title {}",
        quote_apple_script(&n.body),
        quote_apple_script(&n.title)
    );
    let status = std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .status()
        .map_err(|err| NotifyError::Display(Box::new(err)))?;
    if status.success() {
        Ok(())
    } else {
        Err(NotifyError::Display(
            format!("osascript exited with {status}").into(),
        ))
    }
}

#[cfg(not(target_os = "macos"))]
fn fallback(_n: &Notification) -> Result<(), NotifyError> {
    Err(NotifyError::NotRegistered)
}

/// 把字符串包成 AppleScript 字面量。
///
/// 邮件的标题与发件人完全由外部输入控制, 直接拼进脚本等于把 AppleScript 执行权
/// 交给发信人。反斜杠必须先于引号转义, 顺序反了会把已转义的引号再次破坏。
#[cfg(target_os = "macos")]
fn quote_apple_script(s: &str) -> String {
    let s = s
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        // AppleScript 的字符串字面量里不能出现裸换行。
        .replace(['\n', '\r'], " ");
    format!("\"{s}\"")
}

/// 只在 Windows 上有事可做 (通知登记在注册表里)。
pub(super) fn unregister(_app_id: &str) -> Result<(), NotifyError> {
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::quote_apple_script;

    #[test]
    fn quotes_untrusted_text() {
        assert_eq!(quote_apple_script(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(quote_apple_script("x\r\ny"), "\"x  y\"");
    }
}
