//! 时间字段的 JSON 写法与 Go 版 `time.Time` 一致: RFC 3339, 没有值时是 Go 的零值
//! `0001-01-01T00:00:00Z` (界面按这个字符串判断"没有时间")。

use jiff::Timestamp;
use serde::Serializer;

/// Go `time.Time{}` 的 JSON 形式。
pub(crate) const ZERO: &str = "0001-01-01T00:00:00Z";

/// `Option<Timestamp>` 按 Go 的写法输出: `None` 为零值。用于 `#[serde(serialize_with)]`。
pub(crate) fn serialize<S: Serializer>(value: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(t) => s.collect_str(t),
        None => s.serialize_str(ZERO),
    }
}
