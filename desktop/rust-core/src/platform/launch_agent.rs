//! macOS 开机自启: `~/Library/LaunchAgents/<实例标识>.plist`。
//!
//! 只是读写一个文件, 与系统接口无关; 除 macOS 外也在测试里编译, 在 Windows 上就能跑这些用例。

use std::path::{Path, PathBuf};

use super::{BACKGROUND_FLAG, PlatformError};

/// LaunchAgent 文件的位置。开发实例用自己的标识, 不覆盖正式版。
pub(super) fn launch_agent_path(home: &Path, instance_id: &str) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{instance_id}.plist"))
}

/// LaunchAgent 文件存在且指向当前程序。程序挪了位置后旧文件指向不存在的路径, 视为未开启。
pub(super) fn enabled(path: &Path, exe: &str) -> bool {
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    let needle = xml_escape(exe);
    !exe.is_empty() && data.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// 开启时写入 LaunchAgent (直接指向包内可执行文件 + `--background`), 关闭时删除。
pub(super) fn set(
    path: &Path,
    exe: &str,
    instance_id: &str,
    on: bool,
) -> Result<(), PlatformError> {
    if !on {
        return match std::fs::remove_file(path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                Err(PlatformError::Integration(err))
            }
            _ => Ok(()),
        };
    }
    // 直接从下载目录打开未签名的程序时, 系统把它放到只读的随机路径 (App Translocation) 运行,
    // 下次登录这个路径就不存在了。
    if exe.contains("/AppTranslocation/") {
        return Err(PlatformError::Translocated);
    }
    if let Some(dir) = path.parent() {
        create_dir(dir).map_err(PlatformError::Integration)?;
    }
    write_file(path, plist(instance_id, exe).as_bytes()).map_err(PlatformError::Integration)
}

fn plist(instance_id: &str, exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>{BACKGROUND_FLAG}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#,
        xml_escape(instance_id),
        xml_escape(exe)
    )
}

/// 与 Go `xml.EscapeText` 相同的转义: 引号写成数字引用, 制表与换行也转义, XML 不允许的字符换成 U+FFFD。
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c if !in_character_range(c) => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// XML 1.0 允许的字符。
fn in_character_range(c: char) -> bool {
    matches!(c, '\u{09}' | '\u{0A}' | '\u{0D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

#[cfg(unix)]
fn create_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(dir)
}

#[cfg(not(unix))]
fn create_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(path)?
        .write_all(data)
}

#[cfg(not(unix))]
fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/Applications/CZL Mail & Co.app/Contents/MacOS/czlmail";

    #[test]
    fn launch_agent_round_trip() {
        let home = tempfile::tempdir().unwrap();
        let path = launch_agent_path(home.path(), "net.czl.mail.test");
        assert!(path.ends_with("Library/LaunchAgents/net.czl.mail.test.plist"));
        assert!(!enabled(&path, EXE));

        set(&path, EXE, "net.czl.mail.test", true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("<string>net.czl.mail.test</string>"));
        assert!(text.contains(
            "<string>/Applications/CZL Mail &amp; Co.app/Contents/MacOS/czlmail</string>\n\t\t<string>--background</string>"
        ));
        assert!(enabled(&path, EXE));
        // 程序挪了位置后视为未开启。
        assert!(!enabled(&path, "/Users/x/Downloads/czlmail"));

        set(&path, EXE, "net.czl.mail.test", false).unwrap();
        assert!(!path.exists());
        set(&path, EXE, "net.czl.mail.test", false).unwrap();
    }

    #[test]
    fn launch_agent_refuses_translocated_app() {
        let home = tempfile::tempdir().unwrap();
        let path = launch_agent_path(home.path(), "net.czl.mail");
        let exe =
            "/private/var/folders/x/AppTranslocation/ABC/d/CZL Mail.app/Contents/MacOS/czlmail";
        let err = set(&path, exe, "net.czl.mail", true).unwrap_err();
        assert_eq!(err.code(), 2172);
        assert!(!path.exists());
    }

    #[test]
    fn xml_escape_matches_go() {
        assert_eq!(
            xml_escape("a\"b'c&d<e>f\tg\nh\ri\u{1}j\u{FFFE}"),
            "a&#34;b&#39;c&amp;d&lt;e&gt;f&#x9;g&#xA;h&#xD;i\u{FFFD}j\u{FFFD}"
        );
    }
}
