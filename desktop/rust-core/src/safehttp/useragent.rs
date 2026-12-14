/// UA 里冒充的 Chrome 主版本, 偶尔随稳定版上调即可。
const CHROME_VERSION: &str = "140.0.0.0";

/// 返回浏览器样式的 UA, 平台标识跟随运行的系统 (`os` 为空时取本机)。
/// 不少站点与 CDN 拒绝非浏览器 UA: 有的回 403 或验证页, CloudFront 对
/// "Mozilla/5.0 (compatible; ...)" 这类不带平台的 UA 直接回空的 404。
///
/// `os` 认 Go 的 GOOS 写法 (`darwin`) 与 Rust 的 `std::env::consts::OS` 写法 (`macos`)。
pub fn browser_user_agent(os: &str) -> String {
    let os = if os.is_empty() {
        std::env::consts::OS
    } else {
        os
    };
    let platform = match os {
        "darwin" | "macos" => "Macintosh; Intel Mac OS X 10_15_7",
        "ios" => "iPhone; CPU iPhone OS 18_0 like Mac OS X",
        "android" => "Linux; Android 10; K",
        "linux" => "X11; Linux x86_64",
        _ => "Windows NT 10.0; Win64; x64",
    };
    format!(
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_VERSION} Safari/537.36"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_browser_user_agent() {
        for (os, platform) in [
            ("windows", "(Windows NT 10.0; Win64; x64)"),
            ("darwin", "(Macintosh; Intel Mac OS X 10_15_7)"),
            ("macos", "(Macintosh; Intel Mac OS X 10_15_7)"),
            ("linux", "(X11; Linux x86_64)"),
            ("ios", "(iPhone; CPU iPhone OS 18_0 like Mac OS X)"),
            ("android", "(Linux; Android 10; K)"),
        ] {
            let ua = browser_user_agent(os);
            assert!(
                ua.starts_with(&format!("Mozilla/5.0 {platform} AppleWebKit/")),
                "{os}: {ua}"
            );
            assert!(ua.ends_with(" Safari/537.36"), "{os}: {ua}");
            assert!(!ua.contains("compatible"), "{os}: {ua}");
        }
        assert!(browser_user_agent("").starts_with("Mozilla/5.0 ("));
    }
}
