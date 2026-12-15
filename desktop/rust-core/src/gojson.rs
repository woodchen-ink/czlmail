//! 与 Go `encoding/json` 对齐的两处细节。
//!
//! 服务器对象与网盘同步文件曾由 Go 版读写, 迁移后两边的结果要一致:
//! - Go 把 JSON `null` 解进非指针字段时什么也不做 (保持零值); serde 默认报错。
//!   JMAP 服务器常把没有值的属性写成 `null` (如 `"description": null`)。
//! - Go 的 `json.Marshal` 把字符串里的 `<` `>` `&` 与 U+2028 / U+2029 写成 `\u` 转义;
//!   serde_json 原样输出。要求逐字节一致的输出 (如 Sieve 脚本的元数据块) 经 [`to_string`]。

use serde::{Deserialize, Deserializer, Serialize};

/// `#[serde(default, deserialize_with = "crate::gojson::null_default")]`: `null` 视为零值。
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// 与 Go `json.Marshal` 逐字节相同的序列化 (字段顺序由结构体声明决定, 同 Go)。
pub(crate) fn to_string<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    let raw = serde_json::to_string(value)?;
    // 这几个字符在 JSON 里只可能出现在字符串内部, 整体替换不会改动结构。
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize, Default)]
    struct Probe {
        #[serde(default, deserialize_with = "null_default")]
        title: String,
    }

    #[test]
    fn null_becomes_zero_value() {
        let p: Probe = serde_json::from_str(r#"{"title":null}"#).unwrap();
        assert_eq!(p.title, "");
        let p: Probe = serde_json::from_str(r#"{}"#).unwrap();
        assert_eq!(p.title, "");
    }

    #[test]
    fn escapes_like_go() {
        let got = to_string("<a&b>\u{2028}\u{2029}\"\n").unwrap();
        let want = "\"\\u003ca\\u0026b\\u003e\\u2028\\u2029\\\"\\n\"";
        assert_eq!(got, want);
    }
}
