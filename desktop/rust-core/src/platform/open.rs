//! 用系统程序打开文件、在文件夹中选中文件, 以及给下载的文件写 Mark-of-the-Web。

use std::path::Path;

use super::PlatformError;

/// 用关联程序打开文件。Windows 走 ShellExecute (经 `opener`) 而不是 `cmd /c start`:
/// 后者会把文件名里的 `&` `^` 之类当作命令语法解析, 而附件名由发件人决定。
#[cfg(windows)]
pub fn open_path(path: &Path) -> Result<(), PlatformError> {
    opener::open(path).map_err(|err| PlatformError::Open(std::io::Error::other(err)))
}

/// 在资源管理器中选中文件。
#[cfg(windows)]
pub fn reveal_path(path: &Path) -> Result<(), PlatformError> {
    use std::ffi::OsString;
    use std::os::windows::process::CommandExt;

    // "/select," 与路径必须原样拼成一行, 经默认的参数转义后 explorer 会读错。
    let mut arg = OsString::from("/select,\"");
    arg.push(path.as_os_str());
    arg.push("\"");
    // explorer 成功时也常以非零码退出, 只看能否启动。
    std::process::Command::new("explorer.exe")
        .raw_arg(arg)
        .spawn()
        .map(drop)
        .map_err(PlatformError::Reveal)
}

/// 写入 Mark-of-the-Web (`ZoneId=3`, 来自互联网)。失败 (如非 NTFS 卷) 不影响使用。
#[cfg(windows)]
pub fn mark_from_internet(path: &Path) {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let _ = std::fs::write(stream, b"[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(all(not(windows), not(any(target_os = "ios", target_os = "android"))))]
pub fn open_path(path: &Path) -> Result<(), PlatformError> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    spawn(std::process::Command::new(program).arg(path)).map_err(PlatformError::Open)
}

#[cfg(all(not(windows), not(any(target_os = "ios", target_os = "android"))))]
pub fn reveal_path(path: &Path) -> Result<(), PlatformError> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut cmd = std::process::Command::new("open");
        cmd.arg("-R").arg(path);
        cmd
    } else {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(path.parent().unwrap_or(path));
        cmd
    };
    spawn(&mut cmd).map_err(PlatformError::Reveal)
}

/// 只启动不等待; 在后台收掉子进程, 免得留下僵尸进程。
#[cfg(all(not(windows), not(any(target_os = "ios", target_os = "android"))))]
fn spawn(cmd: &mut std::process::Command) -> std::io::Result<()> {
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Mark-of-the-Web 只在 Windows 上有。
#[cfg(not(windows))]
pub fn mark_from_internet(_path: &Path) {}

/// 移动端由原生壳打开文件 (iOS 没有"用系统程序打开某个路径"的命令, 弹预览 / 分享面板)。
/// 回调的第二个参数为 true 表示「在文件夹中显示」, iOS 上同样给分享面板。
#[cfg(any(target_os = "ios", target_os = "android"))]
type Opener = Box<dyn Fn(&Path, bool) -> std::io::Result<()> + Send + Sync>;

#[cfg(any(target_os = "ios", target_os = "android"))]
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

/// 原生壳启动时登记打开文件的回调。只能登记一次, 之后的登记被忽略。
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn set_opener(opener: impl Fn(&Path, bool) -> std::io::Result<()> + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn open_path(path: &Path) -> Result<(), PlatformError> {
    let opener = OPENER.get().ok_or(PlatformError::NativeOpenerMissing)?;
    opener(path, false).map_err(PlatformError::Open)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn reveal_path(path: &Path) -> Result<(), PlatformError> {
    let opener = OPENER.get().ok_or(PlatformError::NativeOpenerMissing)?;
    opener(path, true).map_err(PlatformError::Reveal)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Zone.Identifier 写在文件的备用数据流里, 内容与 Go 版相同。
    #[test]
    fn mark_from_internet_writes_zone_identifier() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a & b.txt");
        std::fs::write(&file, b"x").unwrap();
        mark_from_internet(&file);
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        match std::fs::read(stream) {
            Ok(data) => assert_eq!(data, b"[ZoneTransfer]\r\nZoneId=3\r\n"),
            // 临时目录不在 NTFS 卷上时没有备用数据流, 与 Go 版一样静默跳过。
            Err(err) => eprintln!("skipped: no alternate data streams ({err})"),
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
    }
}
