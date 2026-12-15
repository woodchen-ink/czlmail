//! Go `strings.ToLower` / `strings.ToUpper` / `strings.EqualFold` 的语义: 逐字符的简单大小写映射。
//!
//! Rust 的 `str::to_lowercase` 是完整映射 ('İ' 变成两个字符, 词尾 'Σ' 变成 'ς'),
//! 与 Go 结果不同; 要与 Go 版逐字节一致 (或拿小写副本里的字节位置回到原文) 时用这里的版本。

/// Go `strings.ToLower`。
pub(crate) fn to_lower(s: &str) -> String {
    s.chars().map(lower_char).collect()
}

/// Go `strings.ToUpper`。没有单字符大写的 (如 'ß') 保持原字符。
pub(crate) fn to_upper(s: &str) -> String {
    s.chars().map(upper_char).collect()
}

/// Go `unicode.ToLower`: 单个字符的简单小写映射。
fn lower_char(c: char) -> char {
    // U+0130 的简单小写映射是 'i'; 完整映射多出一个组合点。
    if c == '\u{130}' {
        return 'i';
    }
    single(c.to_lowercase()).unwrap_or(c)
}

/// Go `unicode.ToUpper`: 单个字符的简单大写映射。
fn upper_char(c: char) -> char {
    single(c.to_uppercase()).unwrap_or(c)
}

/// Go `strings.EqualFold`: 按 Unicode 简单大小写折叠比较。
pub(crate) fn equal_fold(a: &str, b: &str) -> bool {
    let mut x = a.chars();
    let mut y = b.chars();
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(c), Some(d)) if fold_eq(c, d) => {}
            _ => return false,
        }
    }
}

fn fold_eq(c: char, d: char) -> bool {
    if c == d {
        return true;
    }
    // 土耳其语的 İ / ı 在 Go 的折叠表里各自独立, 不与 i / I 相等。
    if matches!(c, '\u{130}' | '\u{131}') || matches!(d, '\u{130}' | '\u{131}') {
        return false;
    }
    lower_char(c) == lower_char(d) || upper_char(c) == upper_char(d)
}

fn single(mut it: impl Iterator<Item = char>) -> Option<char> {
    match (it.next(), it.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_case_mapping_like_go() {
        assert_eq!(to_lower("İSTANBUL ΟΔΟΣ"), "istanbul οδοσ");
        assert_eq!(to_upper("straße pt1h"), "STRAßE PT1H");
        assert!(equal_fold("Notes.MD", "notes.md"));
        assert!(equal_fold("\u{212A}", "k"));
        assert!(!equal_fold("ı", "i"));
        assert!(!equal_fold("ab", "a"));
    }
}
