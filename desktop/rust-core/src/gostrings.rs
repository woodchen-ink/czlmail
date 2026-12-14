//! Go `strings.ToLower` / `strings.ToUpper` 的语义: 逐字符的简单大小写映射。
//!
//! Rust 的 `str::to_lowercase` 是完整映射 ('İ' 变成两个字符, 词尾 'Σ' 变成 'ς'),
//! 与 Go 结果不同; 要与 Go 版逐字节一致 (或拿小写副本里的字节位置回到原文) 时用这里的版本。

/// Go `strings.ToLower`。
pub(crate) fn to_lower(s: &str) -> String {
    s.chars()
        .map(|c| {
            // U+0130 的简单小写映射是 'i'; 完整映射多出一个组合点。
            if c == '\u{130}' {
                return 'i';
            }
            single(c.to_lowercase()).unwrap_or(c)
        })
        .collect()
}

/// Go `strings.ToUpper`。没有单字符大写的 (如 'ß') 保持原字符。
pub(crate) fn to_upper(s: &str) -> String {
    s.chars()
        .map(|c| single(c.to_uppercase()).unwrap_or(c))
        .collect()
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
    }
}
