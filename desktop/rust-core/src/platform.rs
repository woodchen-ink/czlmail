//! 各操作系统的集成: 开机自启、协议与文件关联、默认应用、用系统程序打开文件、
//! 以及清理进程的启动与等待。对应 Go 版 `internal/platform`。
//!
//! 需要窗口句柄的部分 (窗口抢前台、读写窗口位置、投递 WM_CLOSE) 属于 Tauri 壳, 不在这里。

mod error;
mod install;
mod open;
mod process;

#[cfg(any(target_os = "macos", test))]
mod launch_agent;

#[cfg(windows)]
mod registry;

#[cfg(windows)]
mod integration_windows;
#[cfg(windows)]
use integration_windows as integration;

#[cfg(target_os = "macos")]
mod integration_darwin;
#[cfg(target_os = "macos")]
use integration_darwin as integration;

#[cfg(not(any(windows, target_os = "macos")))]
mod integration_other;
#[cfg(not(any(windows, target_os = "macos")))]
use integration_other as integration;

pub use error::PlatformError;
pub use install::{attachments_dir, exe_path, files_dir, install_dir};
pub use integration::{INTEGRATION_SUPPORTED, Integration};
#[cfg(any(target_os = "ios", target_os = "android"))]
pub use open::set_opener;
pub use open::{mark_from_internet, open_path, reveal_path};
pub use process::{detach_process, wait_process_exit};

use serde::Serialize;

/// 开机自启: 启动后直接留在托盘, 不弹窗口。
pub const BACKGROUND_FLAG: &str = "--background";

/// 「复制邮件链接」生成的协议: `czlmail://email/<账号>/<邮件id>`、`czlmail://thread/<账号>/<会话id>`。
/// 链接只含服务器内部 id, 不含主题、地址等内容, 贴到别处不会泄露邮件信息。
pub const LINK_SCHEME: &str = "czlmail";

/// 设置页与首次引导用的系统集成状态 (Go 版 `IntegrationStatus`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationStatus {
    /// Go 的 `runtime.GOOS` (windows / darwin / linux / ios / android),
    /// 界面按平台给出不同的说明 (Windows 要去系统设置确认, macOS 直接设置)。
    pub platform: &'static str,
    pub supported: bool,
    pub autostart: bool,
    pub default_mail: bool,
    pub default_calendar: bool,
    /// 双击 .eml 用本程序打开 (只在 Windows 上判断)。
    pub default_eml: bool,
}

impl Integration {
    /// 当前的系统集成状态。
    pub fn status(&self) -> IntegrationStatus {
        IntegrationStatus {
            platform: go_os(),
            supported: INTEGRATION_SUPPORTED,
            autostart: self.autostart_enabled(),
            default_mail: self.is_default_mail(),
            default_calendar: self.is_default_calendar(),
            default_eml: self.is_default_eml(),
        }
    }
}

/// 测试用的系统集成: 假的程序路径, 注册表根换成 `HKCU\Software\czlmail-rust-test\<名字>`。
#[cfg(all(test, windows))]
pub(crate) fn test_integration(name: &str) -> Integration {
    Integration::with(
        r"C:\Program Files\CZL Mail\czlmail.exe",
        registry::Hive::scratch(name),
    )
}

/// 与 Go `runtime.GOOS` 相同的系统名: 界面按这些值分支。
fn go_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}
