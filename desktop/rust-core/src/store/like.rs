//! LIKE 模式的转义。所有 `LIKE ? ESCAPE '\'` 查询共用。

/// 转义 LIKE 的通配符与转义符本身, 让用户输入按字面匹配 (`zhang_` 不能匹配 `zhangx`)。
pub(super) fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::escape_like;

    #[test]
    fn escapes_wildcards_and_backslash() {
        assert_eq!(escape_like(r"a_b%c\d"), r"a\_b\%c\\d");
        assert_eq!(escape_like("中文"), "中文");
    }
}
