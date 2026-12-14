//! macOS: 解压更新包里的新版 .app, 交给一个独立的 shell 进程在本进程退出后替换正在运行的 .app 并重新打开。
//!
//! 不走 DMG: 用户把新版本拖进「应用程序」时旧版本还在运行, 访达会报"正在使用中"。
//!
//! 本机 (Windows) 编译不到这个文件, 只经静态审读; 行为照 Go 版 `update/install_darwin.go`。

use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::error::UpdateError;

/// 先改名旧版本再移入新版本, 任一步失败都把旧版本挪回去, 保证总有一个能打开的 .app。
const REPLACE_SCRIPT: &str = r#"pid="$1"; cur="$2"; next="$3"
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
rm -rf "$cur.old"
mv "$cur" "$cur.old" && mv "$next" "$cur" && rm -rf "$cur.old" || { [ -d "$cur.old" ] && [ ! -d "$cur" ] && mv "$cur.old" "$cur"; }
xattr -dr com.apple.quarantine "$cur" 2>/dev/null
open "$cur""#;

/// 调用方随后应退出应用。
pub(super) fn install_app(archive: &Path) -> Result<(), UpdateError> {
    let current = current_app_bundle()?;
    let staging = archive
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("staging");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&staging)
        .map_err(UpdateError::Install)?;
    // ditto 保留 .app 内的符号链接、可执行权限与签名, unzip 会丢。
    let out = Command::new("ditto")
        .arg("-x")
        .arg("-k")
        .arg(archive)
        .arg(&staging)
        .output()
        .map_err(UpdateError::Install)?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(UpdateError::Unzip(detail));
    }
    let next = first_app(&staging).ok_or(UpdateError::NoAppInArchive)?;

    let parent = current.parent().unwrap_or_else(|| Path::new("/"));
    if !dir_writable(parent) {
        let _ = Command::new("open").arg("-R").arg(&next).spawn();
        return Err(UpdateError::AppDirNotWritable);
    }

    // Go 版用 Setsid 让脚本脱离本进程的会话; 安全 Rust 里没有 setsid, 用新进程组代替:
    // 本进程退出时发给进程组的信号 (如终端关闭) 不会带走脚本。
    Command::new("/bin/sh")
        .arg("-c")
        .arg(REPLACE_SCRIPT)
        .arg("czlmail-update")
        .arg(std::process::id().to_string())
        .arg(&current)
        .arg(&next)
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(UpdateError::Install)
}

fn first_app(dir: &Path) -> Option<PathBuf> {
    let mut apps: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .collect();
    apps.sort();
    apps.into_iter().next()
}

/// 正在运行的 .app 路径 (…/czlmail.app/Contents/MacOS/czlmail → …/czlmail.app)。
fn current_app_bundle() -> Result<PathBuf, UpdateError> {
    let exe = std::env::current_exe().map_err(UpdateError::Install)?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let bundle = exe
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or(UpdateError::NotAppBundle)?;
    let text = bundle.to_string_lossy();
    if !text.ends_with(".app") {
        return Err(UpdateError::NotAppBundle);
    }
    // 从 DMG 或下载目录直接运行时会被 App Translocation 挪到只读的随机路径, 替换不了。
    if text.contains("/AppTranslocation/") || text.starts_with("/Volumes/") {
        return Err(UpdateError::ReadOnlyLocation);
    }
    Ok(bundle)
}

fn dir_writable(dir: &Path) -> bool {
    tempfile::Builder::new()
        .prefix(".czlmail-write-test-")
        .tempfile_in(dir)
        .is_ok()
}
