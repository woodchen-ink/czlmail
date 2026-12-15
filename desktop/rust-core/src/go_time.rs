//! 时间字段的 JSON 写法与 Go 版 `time.Time` 一致: RFC 3339, 有小数秒时去掉末尾的 0 (`RFC3339Nano`)。
//!
//! 两种场合:
//! - 可能没有值的时间 (`Option<Timestamp>`, [`serialize`] / [`deserialize`]): 没有值时是 Go 的零值
//!   `0001-01-01T00:00:00Z` (界面按这个字符串判断"没有时间"; 密钥库里 Go 存的令牌也是这么写的)。
//! - 缓存库里读出的时间 ([`serialize_local`]): 库里存的是 Unix 秒, Go 读出来经 `time.Unix`
//!   落在本机时区, 界面拿到的就是带本机偏移的串。

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use serde::{Deserialize, Deserializer, Serializer};

/// Go `time.Time{}` 的 JSON 形式。
pub(crate) const ZERO: &str = "0001-01-01T00:00:00Z";

/// Go `time.Time{}` 的 Unix 秒 (公元 1 年 1 月 1 日 UTC)。
const ZERO_UNIX: i64 = -62_135_596_800;

/// `Option<Timestamp>` 按 Go 的写法输出: `None` 为零值。用于 `#[serde(serialize_with)]` / `#[serde(with)]`。
pub(crate) fn serialize<S: Serializer>(value: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(t) => s.collect_str(t),
        None => s.serialize_str(ZERO),
    }
}

/// 读 Go 写的时间 (可带小数秒与时区偏移); 零值与 `null` 读作 `None`。用于 `#[serde(with)]`。
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Timestamp>, D::Error> {
    let Some(raw) = Option::<String>::deserialize(d)? else {
        return Ok(None);
    };
    let t: Timestamp = raw.parse().map_err(serde::de::Error::custom)?;
    Ok((t != zero()).then_some(t))
}

/// Go 的零值时间 (`time.Time{}`) 对应的时刻。没有时间的邮件 (如没有 Date 头的 .eml) 转成缓存层类型时用。
pub(crate) fn zero() -> Timestamp {
    Timestamp::from_second(ZERO_UNIX).unwrap_or(Timestamp::MIN)
}

/// 缓存库读出的时间按本机时区输出, 偏移为零时写 `Z`。零值时间写成 [`ZERO`] (Go 的零值不带本机时区)。
/// 用于 `#[serde(serialize_with)]`。
pub(crate) fn serialize_local<S: Serializer>(ts: &Timestamp, s: S) -> Result<S::Ok, S::Error> {
    if *ts == zero() {
        return s.serialize_str(ZERO);
    }
    s.serialize_str(&rfc3339_local(*ts))
}

fn rfc3339_local(ts: Timestamp) -> String {
    rfc3339(&ts.to_zoned_datetime(TimeZone::system()))
}

/// 与 Go `time.Time.MarshalJSON` 相同的文本 (RFC3339Nano): 保留时间自己的偏移, 偏移为零时写 `Z`,
/// 小数秒去掉末尾的 0; 偏移里不足一分钟的秒数舍去 (同 Go)。
pub(crate) fn rfc3339(t: &ZonedDateTime) -> String {
    let mut out = t.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.subsec_nanosecond();
    if nanos > 0 {
        let fraction = format!("{nanos:09}");
        out.push('.');
        out.push_str(fraction.trim_end_matches('0'));
    }
    let offset = t.offset().seconds();
    if offset == 0 {
        out.push('Z');
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let abs = offset.unsigned_abs();
        out.push_str(&format!("{sign}{:02}:{:02}", abs / 3600, abs / 60 % 60));
    }
    out
}

/// 把库里的 Unix 秒还原成时间戳; 超出范围的值 (库被外部改坏) 退回纪元起点, 不让整页列表读不出来。
pub(crate) fn from_unix(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap_or(Timestamp::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use jiff::{Timestamp, tz::TimeZone};
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Probe {
        #[serde(default, with = "super")]
        at: Option<Timestamp>,
    }

    #[test]
    fn formats_like_go_time_marshal_json() {
        let ts = Timestamp::from_second(1_700_000_000).unwrap();
        let printed = rfc3339_local(ts);
        // 解析回来是同一时刻, 且偏移与本机时区一致。
        assert_eq!(printed.parse::<Timestamp>().unwrap(), ts);
        let offset = ts.to_zoned_datetime(TimeZone::system()).offset().seconds();
        assert_eq!(printed.ends_with('Z'), offset == 0);
        assert!(!printed.contains('.'));
    }

    #[test]
    fn optional_time_round_trips_go_zero() {
        let none = Probe { at: None };
        let json = serde_json::to_string(&none).unwrap();
        assert_eq!(json, r#"{"at":"0001-01-01T00:00:00Z"}"#);
        assert_eq!(serde_json::from_str::<Probe>(&json).unwrap(), none);
        assert_eq!(
            serde_json::from_str::<Probe>(r#"{"at":null}"#).unwrap(),
            none
        );
        assert_eq!(serde_json::from_str::<Probe>("{}").unwrap(), none);

        let go = r#"{"at":"2026-12-15T10:00:00.1234567+08:00"}"#;
        let p: Probe = serde_json::from_str(go).unwrap();
        assert_eq!(p.at, Some("2026-12-15T02:00:00.1234567Z".parse().unwrap()));
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            r#"{"at":"2026-12-15T02:00:00.1234567Z"}"#
        );
    }

    #[test]
    fn local_zero_time_is_go_zero() {
        #[derive(Serialize)]
        struct Local {
            #[serde(serialize_with = "serialize_local")]
            at: Timestamp,
        }
        let json = serde_json::to_string(&Local { at: zero() }).unwrap();
        assert_eq!(json, r#"{"at":"0001-01-01T00:00:00Z"}"#);
        assert_eq!(zero(), ZERO.parse::<Timestamp>().unwrap());
    }
}
