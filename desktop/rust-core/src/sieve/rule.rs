//! 规则的数据结构, JSON 形状与 Bulwark 的元数据 (及 Go 版给界面的结构) 相同。

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::gojson::null_default;

/// 一条过滤规则。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub enabled: bool,
    /// all / any
    #[serde(default, deserialize_with = "null_default")]
    pub match_type: String,
    #[serde(default, deserialize_with = "null_default")]
    pub conditions: Vec<Condition>,
    #[serde(default, deserialize_with = "null_default")]
    pub actions: Vec<Action>,
    #[serde(default, deserialize_with = "null_default")]
    pub stop_processing: bool,
}

/// 条件的 `value` 在 JSON 里可以是字符串或字符串数组 (数组表示任一匹配)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Condition {
    /// from to cc subject header size body attachment
    #[serde(default, deserialize_with = "null_default")]
    pub field: String,
    /// contains not_contains is not_is starts_with ends_with matches greater_than less_than has_any has_type
    #[serde(default, deserialize_with = "null_default")]
    pub comparator: String,
    #[serde(default)]
    pub value: StringOrArr,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub header_name: String,
}

/// 规则动作。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    /// move copy forward mark_read star add_label discard reject keep stop
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub kind: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub value: String,
}

/// 兼容 `"a"` 与 `["a","b"]` 两种写法, 输出时单值保持字符串以免改动 Bulwark 写入的内容。
///
/// 与 Go 的 nil 切片对齐: 没有 `value` 字段时为 `None`, 写回时是 `null`;
/// `null` 本身按 Go 的解码结果读成一个空串。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StringOrArr(Option<Vec<String>>);

impl StringOrArr {
    pub fn values(&self) -> &[String] {
        self.0.as_deref().unwrap_or_default()
    }
}

impl From<Vec<String>> for StringOrArr {
    fn from(values: Vec<String>) -> Self {
        Self(Some(values))
    }
}

impl Serialize for StringOrArr {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            Some(values) if values.len() == 1 => values[0].serialize(serializer),
            Some(values) => values.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for StringOrArr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            One(Option<String>),
            Many(Vec<String>),
        }
        Ok(match Wire::deserialize(deserializer)? {
            // Go 先按字符串解: null 解进字符串不报错, 得到一个空串。
            Wire::One(one) => Self(Some(vec![one.unwrap_or_default()])),
            Wire::Many(many) => Self(Some(many)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_or_arr_like_go() {
        let c: Condition = serde_json::from_str(r#"{"value":"a"}"#).unwrap();
        assert_eq!(c.value.values(), ["a"]);
        let c: Condition = serde_json::from_str(r#"{"value":["a","b"]}"#).unwrap();
        assert_eq!(c.value.values(), ["a", "b"]);
        let c: Condition = serde_json::from_str(r#"{"value":null}"#).unwrap();
        assert_eq!(c.value.values(), [""]);
        assert!(serde_json::from_str::<Condition>(r#"{"value":1}"#).is_err());

        let c: Condition = serde_json::from_str(r#"{"field":"from"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"field":"from","comparator":"","value":null}"#
        );
        let c: Condition = serde_json::from_str(r#"{"value":[]}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"field":"","comparator":"","value":[]}"#
        );
    }
}
