//! 与安装包形态有关的全部假设: CI 产物的文件名、安装程序的参数、macOS 的更新包格式。
//!
//! 现在的安装包由 Wails 的 NSIS 脚本生成。安装器换成 Tauri 时只改这里 (以及 CI 的产物命名):
//! - Windows: 文件名 `czlmail-<架构>-installer.exe`, 以 `/S` 静默运行; NSIS 脚本在安装与卸载前
//!   `taskkill` 结束托盘里的旧进程 (不能带 `/T`: 更新器是安装器的父进程), 静默安装完成后
//!   `.onInstSuccess` 重新打开程序。Tauri 的 NSIS 安装包同样认 `/S`, 但「装完重新打开」与
//!   「结束旧进程」要在新的安装脚本 (hooks) 里重新做, 否则静默更新后程序不会回来;
//!   改用 MSI 则参数完全不同 (`msiexec /i <包> /qn`)。
//! - macOS: 在线更新下载 `czlmail-darwin-universal.zip` (里面是签名并钉过公证票据的 .app),
//!   解压后原地替换正在运行的 .app; DMG 只给首次安装的用户下载。Tauri 打的 .app 结构相同,
//!   只要 CI 继续产出同名 zip 就不用改。
//! - Android: 一个 APK 内含 arm64 与 x86_64 两套内核, 系统按设备取用; 安装由宿主交给系统安装器。

use std::path::Path;

use super::error::UpdateError;

/// Android 安装包的文件名, 与 CI 的产物命名一致。
pub const ANDROID_ASSET: &str = "czlmail-android.apk";

/// Windows 安装程序的静默安装参数 (NSIS)。
#[cfg(windows)]
const WINDOWS_SILENT_ARGS: &[&str] = &["/S"];

/// 本平台安装包的文件名, 与 CI 的产物命名一致; 没有本平台的包时为空。
pub fn asset_name() -> &'static str {
    if cfg!(windows) {
        // Go 的 GOARCH 命名: amd64 / arm64 / 386。
        if cfg!(target_arch = "x86_64") {
            "czlmail-amd64-installer.exe"
        } else if cfg!(target_arch = "aarch64") {
            "czlmail-arm64-installer.exe"
        } else if cfg!(target_arch = "x86") {
            "czlmail-386-installer.exe"
        } else {
            ""
        }
    } else if cfg!(target_os = "macos") {
        // macOS 用 .app 的 zip 包原地替换; DMG 只给首次安装的用户下载。
        "czlmail-darwin-universal.zip"
    } else if cfg!(target_os = "android") {
        ANDROID_ASSET
    } else {
        ""
    }
}

/// 安装已下载并校验过的安装包。成功后调用方应退出应用 (留一点时间让界面收到响应):
/// Windows 上安装程序会结束本进程, 装完再打开新版本; macOS 上后台脚本等本进程退出后替换 .app 并重新打开。
///
/// Android 由宿主把 APK 交给系统安装器、iOS 不检查更新, 这里都返回 [`UpdateError::InstallUnsupported`]。
pub fn install(path: &Path) -> Result<(), UpdateError> {
    install_platform(path)
}

#[cfg(windows)]
fn install_platform(path: &Path) -> Result<(), UpdateError> {
    std::process::Command::new(path)
        .args(WINDOWS_SILENT_ARGS)
        .spawn()
        .map(drop)
        .map_err(UpdateError::Install)
}

#[cfg(target_os = "macos")]
fn install_platform(path: &Path) -> Result<(), UpdateError> {
    super::install_macos::install_app(path)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_platform(_path: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::InstallUnsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_name_matches_ci() {
        #[cfg(all(windows, target_arch = "x86_64"))]
        assert_eq!(asset_name(), "czlmail-amd64-installer.exe");
        #[cfg(target_os = "macos")]
        assert_eq!(asset_name(), "czlmail-darwin-universal.zip");
        #[cfg(all(target_os = "linux", not(target_os = "android")))]
        assert_eq!(asset_name(), "");
    }
}
