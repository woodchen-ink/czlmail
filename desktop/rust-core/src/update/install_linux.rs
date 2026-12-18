//! Linux: 以 AppImage 运行时原地替换那个文件, 交给一个独立的 shell 进程在本进程退出后重新打开。
//!
//! deb / rpm 装进系统目录, 替换要 root, 程序里不做: 调用方先用 [`running_appimage`] 判断,
//! 不是 AppImage 时打开下载页让用户自己装 ([`UpdateError::SystemPackage`])。
//!
//! 本机 (Windows) 编译不到这个文件, 靠 CI 的 Linux 任务编译与测试。

use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::error::UpdateError;

/// 等本进程退出后打开新版本。AppImage 运行时给子进程设的 `APPDIR` 等变量指向旧的挂载点, 新进程自己会重设。
const RELAUNCH_SCRIPT: &str = r#"pid="$1"; app="$2"
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
exec "$app""#;

/// 正在运行的 AppImage 文件: AppImage 运行时把它的路径放在环境变量 `APPIMAGE` 里, 把解开的内容所在目录放在 `APPDIR` 里。
///
/// 只认「本程序确实是从 `APPDIR` 里跑起来的」: 用 deb / rpm 装的程序在带着这两个变量的环境里启动时
/// (从另一个 AppImage 里的终端、或有人特意设了变量), 不能去覆盖 `APPIMAGE` 指的那个不相干的文件。
pub(super) fn running_appimage() -> Option<PathBuf> {
    appimage_from(
        std::env::var_os("APPIMAGE").map(PathBuf::from),
        std::env::var_os("APPDIR").map(PathBuf::from),
        std::env::current_exe().ok(),
    )
}

fn appimage_from(
    appimage: Option<PathBuf>,
    appdir: Option<PathBuf>,
    exe: Option<PathBuf>,
) -> Option<PathBuf> {
    let (appimage, appdir, exe) = (appimage?, appdir?, exe?);
    (appimage.is_absolute()
        && appimage.is_file()
        && appdir.is_absolute()
        && exe.starts_with(&appdir))
    .then_some(appimage)
}

/// 调用方随后应退出应用。
pub(super) fn install_appimage(new: &Path) -> Result<(), UpdateError> {
    let current = running_appimage().ok_or(UpdateError::SystemPackage)?;
    replace_file(new, &current).map_err(UpdateError::Install)?;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(RELAUNCH_SCRIPT)
        .arg("czlmail-update")
        .arg(std::process::id().to_string())
        .arg(&current)
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(UpdateError::Install)
}

/// 把 `new` 换到 `current` 的位置上: 先在同一目录写好并加上可执行权限, 再改名覆盖。
/// 改名是原子的, 任何时候那个路径上都是一个完整的文件; 正在运行的旧文件由内核留到进程退出。
fn replace_file(new: &Path, current: &Path) -> std::io::Result<()> {
    let mut staged = current.as_os_str().to_owned();
    staged.push(".new");
    let staged = PathBuf::from(staged);
    let result = std::fs::copy(new, &staged)
        .and_then(|_| std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)))
        .and_then(|()| std::fs::rename(&staged, current));
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appimage_needs_an_existing_file_and_an_exe_inside_appdir() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("czlmail.AppImage");
        std::fs::write(&file, b"x").unwrap();
        let appdir = PathBuf::from("/tmp/.mount_czlmail");
        let exe = appdir.join("usr/bin/czlmail");
        let from = |appimage: Option<PathBuf>, appdir: Option<PathBuf>, exe: &Path| {
            appimage_from(appimage, appdir, Some(exe.to_owned()))
        };

        assert_eq!(
            from(Some(file.clone()), Some(appdir.clone()), &exe),
            Some(file.clone())
        );
        // 系统包装的程序: 变量是别人留下的, 程序不在 APPDIR 里。
        assert_eq!(
            from(
                Some(file.clone()),
                Some(appdir.clone()),
                Path::new("/usr/bin/czlmail")
            ),
            None
        );
        assert_eq!(from(Some(file.clone()), None, &exe), None);
        assert_eq!(from(None, Some(appdir.clone()), &exe), None);
        assert_eq!(
            from(Some(dir.path().join("missing")), Some(appdir.clone()), &exe),
            None
        );
        assert_eq!(
            from(Some(dir.path().to_owned()), Some(appdir.clone()), &exe),
            None
        );
        assert_eq!(
            from(Some(PathBuf::from("czlmail.AppImage")), Some(appdir), &exe),
            None
        );
    }

    #[test]
    fn replace_swaps_content_and_makes_it_executable() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("czlmail.AppImage");
        let new = dir.path().join("download");
        std::fs::write(&current, b"old").unwrap();
        std::fs::write(&new, b"new version").unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o600)).unwrap();

        replace_file(&new, &current).unwrap();

        assert_eq!(std::fs::read(&current).unwrap(), b"new version");
        let mode = std::fs::metadata(&current).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(!dir.path().join("czlmail.AppImage.new").exists());
    }

    #[test]
    fn failed_replace_keeps_the_current_file() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("czlmail.AppImage");
        std::fs::write(&current, b"old").unwrap();

        assert!(replace_file(&dir.path().join("missing"), &current).is_err());

        assert_eq!(std::fs::read(&current).unwrap(), b"old");
        assert!(!dir.path().join("czlmail.AppImage.new").exists());
    }
}
