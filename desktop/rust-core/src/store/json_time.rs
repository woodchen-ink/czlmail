//! 给界面的时间字段按 Go `time.Time` 的 JSON 写法输出: RFC 3339, 本机时区的偏移,
//! 偏移为零时写 `Z`, 有小数秒时去掉末尾的 0 (`RFC3339Nano`)。
//!
//! 库里存的是 Unix 秒, Go 读出来经 `time.Unix` 落在本机时区, 界面拿到的就是带本机偏移的串。

use jiff::{Timestamp, tz::TimeZone};
use serde::Serializer;

pub(crate) fn serialize<S: Serializer>(ts: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&go_rfc3339(*ts))
}

fn go_rfc3339(ts: Timestamp) -> String {
    let zoned = ts.to_zoned_datetime(TimeZone::system());
    let mut out = zoned.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = ts.subsec_nanosecond().unsigned_abs();
    if nanos != 0 {
        let fraction = format!("{nanos:09}");
        out.push('.');
        out.push_str(fraction.trim_end_matches('0'));
    }
    let offset = zoned.offset().seconds();
    if offset == 0 {
        out.push('Z');
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let minutes = offset.unsigned_abs() / 60;
        out.push_str(&format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60));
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

    use super::go_rfc3339;

    #[test]
    fn formats_like_go_time_marshal_json() {
        let ts = Timestamp::from_second(1_700_000_000).unwrap();
        let printed = go_rfc3339(ts);
        // 解析回来是同一时刻, 且偏移与本机时区一致。
        assert_eq!(printed.parse::<Timestamp>().unwrap(), ts);
        let offset = ts.to_zoned_datetime(TimeZone::system()).offset().seconds();
        assert_eq!(printed.ends_with('Z'), offset == 0);
        assert!(!printed.contains('.'));
    }
}
