//! 与安装位置有关的假设, 集中在这一处。
//!
//! 现在的约定 (沿用 Wails 版的安装器): 程序装在一个用户可写的目录里 (Windows
//! `%LOCALAPPDATA%\CZL\CZL Mail`), 已打开的附件与网盘文件落在安装目录下的 `attachments` / `files`。
//! 换成 Tauri 安装器后安装位置可能变化, 只改这里。

use std::io;
use std::path::{Path, PathBuf};

/// 安装目录下存放已打开附件的子目录名。
const ATTACHMENTS_DIR: &str = "attachments";
/// 安装目录下存放已打开网盘文件的子目录名。
const FILES_DIR: &str = "files";

/// 本程序的可执行文件。macOS 上解开符号链接 (Go 版 `filepath.EvalSymlinks`):
/// LaunchAgent 与「是否已开启」的比对都要用真实路径。
pub fn exe_path() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if cfg!(target_os = "macos") {
        return Ok(std::fs::canonicalize(&exe).unwrap_or(exe));
    }
    Ok(exe)
}

/// 安装目录: 可执行文件所在的目录。
pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

/// 安装目录下的已打开附件目录。
pub fn attachments_dir(install: &Path) -> PathBuf {
    install.join(ATTACHMENTS_DIR)
}

/// 安装目录下的已打开网盘文件目录。
pub fn files_dir(install: &Path) -> PathBuf {
    install.join(FILES_DIR)
}
