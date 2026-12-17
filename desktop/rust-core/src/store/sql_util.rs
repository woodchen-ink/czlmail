//! 邮件查询共用的小工具: 取一列字符串、拼 `IN (?, ?, …)`、动态参数。

use rusqlite::{Connection, Params, types::Value};

use super::{StoreError, StoreResult};

/// 执行查询并取第一列的字符串。
pub(super) fn collect_strings(
    db: &Connection,
    sql: &str,
    params: impl Params,
) -> StoreResult<Vec<String>> {
    let mut stmt = db.prepare(sql).map_err(StoreError::query)?;
    let rows = stmt
        .query_map(params, |r| r.get::<_, String>(0))
        .map_err(StoreError::query)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::query)
}

/// `n` 个以 `sep` 隔开的 `?`, 放进 `IN (…)`; 调用方保证 `n > 0`。
pub(super) fn placeholders(n: usize, sep: &str) -> String {
    vec!["?"; n].join(sep)
}

/// 动态拼出的条件对应的参数。
pub(super) fn text(s: &str) -> Value {
    Value::Text(s.to_owned())
}

pub(super) fn int(n: i64) -> Value {
    Value::Integer(n)
}

/// 分页参数; 超出 i64 的值按 SQLite 的"不限"处理。
pub(super) fn count(n: usize) -> Value {
    Value::Integer(i64::try_from(n).unwrap_or(-1))
}

/// 转义 LIKE 的通配符与转义符本身, 让用户输入按字面匹配 (`zhang_` 不能匹配 `zhangx`)。
/// 所有 `LIKE ? ESCAPE '\'` 查询共用。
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
