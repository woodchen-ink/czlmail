//! CZL Mail 只能经 FFI 调用的系统接口。
//!
//! 内核 (`czlmail-core`) 禁用 unsafe; 确实没有安全封装可用的系统调用集中在这里,
//! 对外只暴露安全的函数与类型。每个 unsafe 块都写明它依赖的前提。
//!
//! - Windows 拼写检查 API (COM, 固定在一条系统线程上调用): [`spell`]
//! - Windows 按进程号等待进程退出: [`process`]
//! - Windows 主窗口的位置记忆与抢前台: [`window`]
//! - Windows 把本地文件拖出应用 (附件拖到文件夹、桌面): [`drag`]
//! - WebView2 的进程失败事件 (渲染进程退出后重载主页面): [`webview`]
//! - macOS LaunchServices (默认邮件 / 日历应用): [`launch_services`]
//! - macOS 系统通知 (UNUserNotificationCenter, 点开能回到本应用): [`user_notifications`]
//! - 系统证书存储里带私钥的证书 (Windows 个人证书存储 + CNG, macOS 钥匙串身份), S/MIME 签名用: [`cert_store`]

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod spell;

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod process;

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod window;

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod webview;

#[cfg(windows)]
#[allow(unsafe_code)]
pub mod drag;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod launch_services;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod user_notifications;

#[cfg(any(windows, target_os = "macos"))]
#[allow(unsafe_code)]
pub mod cert_store;
