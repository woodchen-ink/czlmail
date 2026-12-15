//! 与 Go 标准库逐字一致的字符串小工具: 文件名比较、`/` 分隔的相对路径与路径段转义。
//! 笔记名在两个版本之间比较与排序, 行为必须相同。

// 大小写与折叠比较与缓存层、验证码识别共用一份 (Go 的 `strings.ToLower` / `strings.EqualFold`):
// 不做词尾 σ→ς, `İ` 得到单个 `i` (字节长度检查依赖这一点)。
pub(super) use crate::gostrings::{equal_fold, to_lower as lower};

/// 最后一个 `.` 起的扩展名 (含点); 调用方按不区分大小写比较。
pub(super) fn extension(name: &str) -> &str {
    name.rfind('.').map_or("", |i| &name[i..])
}

/// Go 的 `path.Clean`, 只处理 `/` 分隔的路径。
pub(super) fn clean(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let rooted = path.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|last| *last != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// Go 的 `path.Dir`。
pub(super) fn dir(path: &str) -> String {
    let head = path.rfind('/').map_or("", |i| &path[..=i]);
    clean(head)
}

/// Go 的 `path.Base`。
pub(super) fn base(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    trimmed.rfind('/').map_or(trimmed, |i| &trimmed[i + 1..])
}

/// Go 的 `url.PathEscape`: 路径段里只保留字母数字与 `-_.~$&+:=@`, 其余按字节 `%XX`。
pub(super) fn path_escape(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+:=@".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0xF)]));
        }
    }
    out
}

/// Go 的 `url.PathUnescape`: `%XX` 解码, `+` 保持原样; 格式不对时报错。
/// 解出的字节不是合法 UTF-8 时按替换字符处理 (Go 的字符串能装任意字节, 这里只影响匹配不上的名字)。
pub(super) fn path_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hi = bytes.get(i + 1).and_then(|c| char::from(*c).to_digit(16))?;
            let lo = bytes.get(i + 2).and_then(|c| char::from(*c).to_digit(16))?;
            out.push(u8::try_from(hi * 16 + lo).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_go_path_and_case_helpers() {
        for (input, want) in [
            ("", "."),
            ("a/b", "a/b"),
            ("a//b/", "a/b"),
            ("./a", "a"),
            ("a/../..", ".."),
            ("../../secret.md", "../../secret.md"),
            ("/../a", "/a"),
            ("a/./b/../c", "a/c"),
        ] {
            assert_eq!(clean(input), want, "{input}");
        }
        assert_eq!(dir("公司/资料.md"), "公司");
        assert_eq!(dir("pic.png"), ".");
        assert_eq!(base("公司/assets/图.png"), "图.png");
        assert_eq!(path_escape("a b/图?.png"), "a%20b%2F%E5%9B%BE%3F.png");
        assert_eq!(
            path_unescape("space%20name.md").as_deref(),
            Some("space name.md")
        );
        assert_eq!(path_unescape("a+b"), Some("a+b".into()));
        assert_eq!(path_unescape("bad%2"), None);
        assert!(equal_fold("Notes.MD", "notes.md"));
        assert!(equal_fold("\u{212A}", "k"));
        assert!(!equal_fold("ı", "i"));
        assert_eq!(lower("İA"), "ia");
        assert_eq!(extension("a.b.MD"), ".MD");
        assert_eq!(extension("noext"), "");
    }
}
