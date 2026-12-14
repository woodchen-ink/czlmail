//! 与 Go `encoding/json` 读法一致的 serde 辅助。
//!
//! Go 把 JSON `null` 读进字符串、数字、布尔、切片时什么都不做 (保留零值), serde 默认会报错;
//! 同一份文件或同一个响应两边都要读得懂, 所以这类字段用 [`null_as_default`]。

use serde::{Deserialize, Deserializer};

/// `null` 读作类型的零值, 其余照常解析。配合 `#[serde(default)]` 处理字段缺失。
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
