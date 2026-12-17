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

/// 带变音符号的拉丁字母与检索时折成的基本字母: 搜「novak」要能找到「Nováková」,
/// 搜「NOVÁK」要能找到「novák」。
#[rustfmt::skip]
const FOLDS: &[(char, &str)] = &[
    ('á', "a"), ('à', "a"), ('â', "a"), ('ä', "a"), ('ã', "a"), ('å', "a"), ('ą', "a"), ('ă', "a"),
    ('č', "c"), ('ć', "c"), ('ç', "c"),
    ('ď', "d"), ('đ', "d"),
    ('é', "e"), ('è', "e"), ('ê', "e"), ('ë', "e"), ('ě', "e"), ('ę', "e"),
    ('í', "i"), ('ì', "i"), ('î', "i"), ('ï', "i"),
    ('ĺ', "l"), ('ľ', "l"), ('ł', "l"),
    ('ň', "n"), ('ń', "n"), ('ñ', "n"),
    ('ó', "o"), ('ò', "o"), ('ô', "o"), ('ö', "o"), ('õ', "o"), ('ő', "o"), ('ø', "o"),
    ('ŕ', "r"), ('ř', "r"),
    ('š', "s"), ('ś', "s"), ('ş', "s"), ('ș', "s"), ('ß', "ss"),
    ('ť', "t"), ('ţ', "t"), ('ț', "t"),
    ('ú', "u"), ('ù', "u"), ('û', "u"), ('ü', "u"), ('ů', "u"), ('ű', "u"),
    ('ý', "y"), ('ÿ', "y"),
    ('ž', "z"), ('ź', "z"), ('ż', "z"),
];

/// 转成小写并按 [`FOLDS`] 去掉变音符号, 与 [`fold_sql`] 的结果一致。
pub(super) fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(char::to_lowercase) {
        match FOLDS.iter().find(|(c, _)| *c == ch) {
            Some((_, plain)) => out.push_str(plain),
            None => out.push(ch),
        }
    }
    out
}

/// 对 SQL 表达式做 [`fold`] 同样的折叠。SQLite 的 lower() 只认 ASCII,
/// 所以 [`FOLDS`] 的大写字母也要逐个替换。
pub(super) fn fold_sql(expr: &str) -> String {
    let mut sql = format!("lower({expr})");
    for (c, plain) in FOLDS {
        let mut upper = c.to_uppercase();
        let cap = match (upper.next(), upper.next()) {
            (Some(u), None) if u != *c => Some(u),
            _ => None,
        };
        for v in std::iter::once(*c).chain(cap) {
            sql = format!("replace({sql}, '{v}', '{plain}')");
        }
    }
    sql
}

/// `expr LIKE ?` 的不分大小写、不分变音符号的写法; 参数用 [`fold_like`]。
pub(super) fn folded_like(expr: &str) -> String {
    format!(r"{} LIKE ? ESCAPE '\'", fold_sql(expr))
}

/// [`folded_like`] 的参数: 子串匹配 s。
pub(super) fn fold_like(s: &str) -> Value {
    text(&format!("%{}%", escape_like(&fold(s))))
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
