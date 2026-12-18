//! 与安装包形态有关的全部假设: CI 产物的文件名、安装程序的参数、macOS 的更新包格式。
//!
//! 安装包由 Tauri 打出, `build.ps1` 与 `.github/workflows/release.yml` 把它们改成下面的名字。形态与
//! Wails 版相同, 旧版 (Go) 的更新器也按这些约定安装新版; 改动任何一条都会让旧版用户升级不上来:
//! - Windows: 文件名 `czlmail-<架构>-installer.exe` (架构沿用 Go 的写法 amd64 / arm64), 以 `/S` 静默运行,
//!   不带别的参数。自定义的 NSIS 模板 (`src-tauri/windows/installer.nsi`) 在安装与卸载前按完整路径结束
//!   正在运行的 czlmail.exe (不结束进程树: 更新器是安装器的父进程), 静默安装成功后 `.onInstSuccess`
//!   重新打开程序 —— 上游模板要另带 `/R` 才打开, 这里不能依赖它。
//!   改用 MSI 则参数完全不同 (`msiexec /i <包> /qn`), 不要换。
//! - macOS: 在线更新下载 `czlmail-darwin-universal.zip` (里面是签名并钉过公证票据的 `czlmail.app`:
//!   CI 把 Tauri 打出的 `CZL Mail.app` 改回 Wails 版的包名), 解压后原地替换正在运行的 .app;
//!   DMG 只给首次安装的用户下载。
//! - Linux: 发 `czlmail-linux-amd64.AppImage` / `.deb` / `.rpm` 三种。在线更新只对 AppImage 生效:
//!   下载新的 AppImage 校验后原地替换正在运行的那个文件, 退出后重新打开 (`install_linux.rs`);
//!   deb / rpm 装在系统目录里, 程序换不了, 改为打开下载页 (2156)。只发 x86_64。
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
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        // 在线更新只换 AppImage; deb / rpm 由用户从下载页取。
        "czlmail-linux-amd64.AppImage"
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

#[cfg(target_os = "linux")]
fn install_platform(path: &Path) -> Result<(), UpdateError> {
    super::install_linux::install_appimage(path)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn install_platform(_path: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::InstallUnsupported)
}

/// 本机的安装方式程序里更新不了, 只能让用户从下载页取新的安装包: Linux 上不是以 AppImage 运行时如此。
/// 调用方据此在下载之前就打开下载页并报 [`UpdateError::SystemPackage`], 不白下一个用不上的包。
pub fn manual_install_only() -> bool {
    #[cfg(target_os = "linux")]
    return super::install_linux::running_appimage().is_none();
    #[cfg(not(target_os = "linux"))]
    false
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
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(asset_name(), "czlmail-linux-amd64.AppImage");
    }
}
