use serde::{Deserialize, Deserializer};

/// 字段为 `null` 时取默认值。JMAP 服务器常把空列表、空表写成 null
/// (如 /set 的 notCreated), serde 的 `default` 只管字段缺失, 遇到 null 会报错。
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
