//! 启动参数、单实例与系统转来的打开请求。
//!
//! 程序已在托盘里运行时再次启动, 唤出已有窗口而不是开第二个实例: 两个实例会争用同一个缓存库与推送连接。
//! mailto / webcal / `czlmail://` 链接与 .eml / .ics 文件在 Windows、Linux 上经命令行传入
//! (首次启动是本进程的参数, 已在运行时由单实例插件转给已有实例), macOS 上经 Apple 事件
//! (`RunEvent::Opened`)。认出要打开什么由内核的 [`ShellHooks::handle_args`] 决定。
//!
//! [`ShellHooks::handle_args`]: czlmail_core::shell::ShellHooks::handle_args

use std::path::Path;

use tauri::{AppHandle, Manager, Url, Wry};

use crate::{host::Shell, window};

/// 开机自启时带的参数: 直接留在托盘, 不显示窗口。
pub(crate) const BACKGROUND_FLAG: &str = "--background";

/// 本进程是否应在后台启动。只有关闭窗口能缩到托盘的平台才这样做, 否则窗口永远出不来。
pub(crate) fn start_hidden(args: &[String]) -> bool {
    window::HIDE_ON_CLOSE && args.iter().any(|arg| arg == BACKGROUND_FLAG)
}

/// 已在运行的实例收到再次启动的参数 (`argv` 含程序本身)。认不出要打开的东西就只唤出窗口。
pub(crate) fn on_second_instance(app: &AppHandle<Wry>, argv: Vec<String>, cwd: String) {
    let args = resolve_relative_paths(argv.into_iter().skip(1).collect(), Path::new(&cwd));
    let shell = app.state::<Shell>();
    if !shell.hooks().handle_args(&args) {
        window::show(app);
    }
}

/// macOS 经 Apple 事件转来的链接与文件: 文件换成本地路径, 其余原样交给内核。
#[cfg(any(target_os = "macos", test))]
pub(crate) fn opened_args(urls: &[Url]) -> Vec<String> {
    urls.iter()
        .map(|url| {
            if url.scheme() == "file"
                && let Ok(path) = url.to_file_path()
            {
                return path.to_string_lossy().into_owned();
            }
            url.to_string()
        })
        .collect()
}

/// 再次启动时的相对路径是相对那个进程的工作目录, 不是已运行实例的: 先拼成绝对路径。
/// 链接 (带协议名的) 与开关 (`--` 开头的) 不动。
fn resolve_relative_paths(args: Vec<String>, cwd: &Path) -> Vec<String> {
    args.into_iter()
        .map(|arg| {
            let path = Path::new(&arg);
            if arg.starts_with('-') || has_scheme(&arg) || !path.is_relative() {
                return arg;
            }
            cwd.join(path).to_string_lossy().into_owned()
        })
        .collect()
}

/// 形如 `mailto:` / `czlmail://` 的链接。单个字母的「协议」是 Windows 盘符。
fn has_scheme(arg: &str) -> bool {
    Url::parse(arg).is_ok_and(|url| url.scheme().len() > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn background_flag() {
        assert_eq!(
            start_hidden(&strings(&["--background"])),
            window::HIDE_ON_CLOSE
        );
        assert!(!start_hidden(&strings(&["mailto:a@b.c"])));
    }

    #[test]
    fn relative_paths_follow_the_second_instance() {
        let cwd = std::env::temp_dir();
        let args = resolve_relative_paths(
            strings(&[
                "mail.eml",
                "mailto:someone@example.com",
                "czlmail://email/acc/id",
                "webcal://example.com/a.ics",
                "--background",
            ]),
            &cwd,
        );
        assert_eq!(args[0], cwd.join("mail.eml").to_string_lossy());
        assert_eq!(
            &args[1..],
            &strings(&[
                "mailto:someone@example.com",
                "czlmail://email/acc/id",
                "webcal://example.com/a.ics",
                "--background",
            ])[..]
        );
    }

    #[cfg(windows)]
    #[test]
    fn drive_paths_are_not_links() {
        let args = resolve_relative_paths(strings(&[r"C:\mail\a.eml"]), Path::new(r"D:\x"));
        assert_eq!(args, strings(&[r"C:\mail\a.eml"]));
    }

    #[test]
    fn opened_files_become_paths() {
        let file = Url::from_file_path(std::env::temp_dir().join("a b.ics")).unwrap();
        let link = Url::parse("mailto:someone@example.com").unwrap();
        let args = opened_args(&[file, link]);
        assert_eq!(
            args[0],
            std::env::temp_dir().join("a b.ics").to_string_lossy()
        );
        assert_eq!(args[1], "mailto:someone@example.com");
    }
}
