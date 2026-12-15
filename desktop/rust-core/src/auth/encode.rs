//! 与 Go 标准库逐字节一致的几个编码: 授权地址与令牌请求体按 `url.Values.Encode` 拼,
//! 结果页按 `html.EscapeString` 转义。

use std::fmt::Write as _;

/// `url.QueryEscape`: 字母数字与 `-_.~` 原样, 空格写成 `+`, 其余按字节 `%XX` (大写)。
pub(super) fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            _ => {
                // 写进 String 不会失败。
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// `url.Values.Encode`: 按键排序 (同键保持原顺序), `k=v` 以 `&` 相连。
pub(super) fn encode_values(pairs: &[(&str, &str)]) -> String {
    let mut sorted: Vec<&(&str, &str)> = pairs.iter().collect();
    sorted.sort_by_key(|(k, _)| *k);
    let mut out = String::new();
    for (k, v) in sorted {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&query_escape(k));
        out.push('=');
        out.push_str(&query_escape(v));
    }
    out
}

/// `html.EscapeString`: 转义 `<>&'"` 五个字符。
pub(super) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&#34;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_escape_matches_go() {
        assert_eq!(
            query_escape("openid urn:ietf:params:oauth:scope:mail"),
            "openid+urn%3Aietf%3Aparams%3Aoauth%3Ascope%3Amail"
        );
        assert_eq!(query_escape("a*b~c/é"), "a%2Ab~c%2F%C3%A9");
    }

    #[test]
    fn encode_values_sorts_keys() {
        assert_eq!(
            encode_values(&[
                ("state", "s"),
                ("client_id", "c"),
                ("access_type", "offline")
            ]),
            "access_type=offline&client_id=c&state=s"
        );
    }

    #[test]
    fn html_escape_matches_go() {
        assert_eq!(
            html_escape(r#"<a href="x">'&'</a>"#),
            "&lt;a href=&#34;x&#34;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
