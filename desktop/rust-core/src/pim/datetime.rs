//! JSCalendar 的时间值与 Go `time` 包的对齐。
//!
//! - 解析: LocalDateTime (`2006-01-02T15:04:05`, 也接受只写日期) 与带 `Z` / 偏移的 UTCDateTime,
//!   规则同 Go `time.Parse`: 小时可以只写一位, 秒后可带 `.` 或 `,` 小数, 日期按月份校验。
//! - 墙上时间落到时区: 照搬 Go `time.Date` 的算法。夏令时跳过的那段 Go 并不总是往后挪
//!   (纽约 02:30 落成 01:30 EST, 布拉格 02:30 落成 03:30 CEST), 重复的那段取较早的一个;
//!   jiff 的几种消歧策略都对不上, 所以按 Go 的查表步骤算。
//! - 给界面的 JSON 与 Go `time.Time` 的 `MarshalJSON` 相同 (RFC 3339, 小数去掉末尾的 0,
//!   零偏移写 `Z`)。

use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp, ZonedDateTime};
use serde::Serializer;

use super::PimError;

/// JSCalendar 的无时区时间格式 (Go 版的 `pim.LocalDateTime`), 用于 `strftime`。
pub const LOCAL_DATE_TIME: &str = "%Y-%m-%dT%H:%M:%S";

/// 按 [`LOCAL_DATE_TIME`] 写出墙上时间 (重复事件覆盖项的键就是这个格式)。
pub fn format_local(t: &ZonedDateTime) -> String {
    t.strftime(LOCAL_DATE_TIME).to_string()
}

/// 解析 LocalDateTime (或带偏移的 UTCDateTime), 结果放在 `tz` 里。
pub fn parse_local_in(s: &str, tz: &TimeZone) -> Result<ZonedDateTime, PimError> {
    let invalid = || PimError::InvalidDateTime(s.to_owned());
    let s = s.trim();
    // 带 Z 或偏移的按 RFC 3339 读, 换到 tz 显示。
    if let Some((dt, Some(offset))) = parse_fields(s, true) {
        let ts = dt
            .to_zoned_datetime(TimeZone::UTC)
            .ok()
            .and_then(|z| {
                z.timestamp()
                    .checked_sub(SignedDuration::from_secs(i64::from(offset)))
                    .ok()
            })
            .ok_or_else(invalid)?;
        return Ok(ts.to_zoned_datetime(tz.clone()));
    }
    let padded;
    let s = if s.len() == "2006-01-02".len() {
        padded = format!("{s}T00:00:00");
        padded.as_str()
    } else {
        s
    };
    match parse_fields(s, false) {
        Some((dt, None)) => go_date(dt, tz).ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

/// 解析 RFC 3339 时间 (`Z` 或 `±hh:mm`), 保留原偏移 (Go `time.Parse(time.RFC3339, s)`)。
pub(crate) fn parse_rfc3339(s: &str) -> Option<ZonedDateTime> {
    let (dt, offset) = parse_fields(s, true)?;
    let offset = offset?;
    let tz = if offset == 0 {
        TimeZone::UTC
    } else {
        TimeZone::fixed(Offset::from_seconds(offset).ok()?)
    };
    let ts = dt
        .to_zoned_datetime(TimeZone::UTC)
        .ok()?
        .timestamp()
        .checked_sub(SignedDuration::from_secs(i64::from(offset)))
        .ok()?;
    Some(ts.to_zoned_datetime(tz))
}

/// 墙上时间落到时区, 与 Go `time.Date(..., loc)` 结果相同。
///
/// Go 的步骤: 把墙上时间当 UTC 得到 `unix`, 查 `unix` 时刻的偏移 o1;
/// o1 非零时再查 `unix - o1` 时刻的偏移 o2, 结果是 `unix - o2`。
pub(crate) fn go_date(dt: DateTime, tz: &TimeZone) -> Option<ZonedDateTime> {
    let unix = dt.to_zoned_datetime(TimeZone::UTC).ok()?.timestamp();
    let shift = |ts: Timestamp, offset: Offset| {
        ts.checked_sub(SignedDuration::from_secs(i64::from(offset.seconds())))
            .ok()
    };
    let o1 = tz.to_offset(unix);
    let ts = if o1.seconds() == 0 {
        unix
    } else {
        let o2 = tz.to_offset(shift(unix, o1)?);
        shift(unix, o2)?
    };
    Some(ts.to_zoned_datetime(tz.clone()))
}

/// 绝对时间加减, 与 Go `Time.Add` 相同 (超出可表示范围时不动, 只在公元 9999 年之外发生)。
pub(crate) fn add(t: &ZonedDateTime, d: SignedDuration) -> ZonedDateTime {
    t.checked_add(d).unwrap_or_else(|_| t.clone())
}

/// 与 Go `time.Time.MarshalJSON` 相同的文本 (RFC3339Nano)。
pub(crate) fn go_rfc3339(t: &ZonedDateTime) -> String {
    let mut out = t.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.subsec_nanosecond();
    if nanos > 0 {
        let frac = format!("{nanos:09}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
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

pub(crate) fn serialize_go_time<S: Serializer>(
    t: &ZonedDateTime,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&go_rfc3339(t))
}

/// 按 Go `time.Parse` 的 "2006-01-02T15:04:05" (`with_zone` 时后接 "Z07:00") 读出各字段。
/// 返回墙上时间与偏移秒数 (没有时区部分时为 `None`); 格式不对或有多余文字时返回 `None`。
fn parse_fields(s: &str, with_zone: bool) -> Option<(DateTime, Option<i32>)> {
    let mut p = Cursor(s.as_bytes());
    let year = p.fixed(4)?;
    p.literal(b'-')?;
    let month = p.fixed(2)?;
    p.literal(b'-')?;
    let day = p.fixed(2)?;
    p.literal(b'T')?;
    let hour = p.hour()?;
    p.literal(b':')?;
    let minute = p.fixed(2)?;
    p.literal(b':')?;
    let second = p.fixed(2)?;
    let nanos = p.fraction();
    if !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let offset = if with_zone { Some(p.zone()?) } else { None };
    if !p.0.is_empty() {
        return None;
    }
    let dt = DateTime::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
        nanos,
    )
    .ok()?;
    Some((dt, offset))
}

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn literal(&mut self, c: u8) -> Option<()> {
        let (&first, rest) = self.0.split_first()?;
        (first == c).then(|| self.0 = rest)
    }

    /// 恰好 `n` 位数字。
    fn fixed(&mut self, n: usize) -> Option<u32> {
        let digits = self.0.get(..n)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.0 = &self.0[n..];
        Some(
            digits
                .iter()
                .fold(0, |acc, d| acc * 10 + u32::from(d - b'0')),
        )
    }

    /// Go 的 "15": 一位或两位数字。
    fn hour(&mut self) -> Option<u32> {
        let two = self.0.get(1).is_some_and(u8::is_ascii_digit);
        self.fixed(if two { 2 } else { 1 })
    }

    /// 秒后的小数 (`.5` / `,5`), 只取前 9 位, 其余数字一并跳过。没有时为 0。
    fn fraction(&mut self) -> i32 {
        let has = matches!(self.0, [b'.' | b',', d, ..] if d.is_ascii_digit());
        if !has {
            return 0;
        }
        let digits = self.0[1..]
            .iter()
            .take_while(|d| d.is_ascii_digit())
            .count();
        let mut nanos: i32 = 0;
        for i in 0..9 {
            let d = if i < digits { self.0[1 + i] - b'0' } else { 0 };
            nanos = nanos * 10 + i32::from(d);
        }
        self.0 = &self.0[1 + digits..];
        nanos
    }

    /// Go 的 "Z07:00": `Z` 或 `±hh:mm` (时 ≤ 24, 分 ≤ 60, 同 Go 的范围检查)。
    fn zone(&mut self) -> Option<i32> {
        if self.literal(b'Z').is_some() {
            return Some(0);
        }
        let sign = match self.0.first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        self.0 = &self.0[1..];
        let hours = self.fixed(2)?;
        self.literal(b':')?;
        let minutes = self.fixed(2)?;
        if hours > 24 || minutes > 60 {
            return None;
        }
        let secs = i32::try_from(hours * 3600 + minutes * 60).ok()?;
        Some(sign * secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    // 期望值由 Go 版 parseLocal(s, America/New_York) 生成 (MarshalJSON 的文本)。
    #[test]
    fn parse_local_like_go() {
        let ny = tz("America/New_York");
        let cases = [
            // 夏令时跳过的 02:30: Go 落成 01:30 EST。
            ("2026-03-08T02:30:00", Some("2026-03-08T01:30:00-05:00")),
            // 重复的 01:30: Go 取较早的 EDT。
            ("2026-11-01T01:30:00", Some("2026-11-01T01:30:00-04:00")),
            ("2026-03-08T07:30:00Z", Some("2026-03-08T03:30:00-04:00")),
            ("2026-11-01", Some("2026-11-01T00:00:00-04:00")),
            ("2026-11-01T1:30:00", Some("2026-11-01T01:30:00-04:00")),
            ("2026-11-01T01:30:00.5", Some("2026-11-01T01:30:00.5-04:00")),
            ("2026-02-30T00:00:00", None),
            (
                "2026-11-01T01:30:00+01:00",
                Some("2026-10-31T20:30:00-04:00"),
            ),
            ("x", None),
        ];
        for (input, want) in cases {
            let got = parse_local_in(input, &ny).ok().map(|z| go_rfc3339(&z));
            assert_eq!(got.as_deref(), want, "parse_local_in({input:?})");
        }
    }

    // 布拉格 (东半球) 跳过的 02:30 Go 落成 03:30 CEST, 与纽约方向相反。
    #[test]
    fn gap_in_eastern_zone_like_go() {
        let got = parse_local_in("2026-03-29T02:30:00", &tz("Europe/Prague")).unwrap();
        assert_eq!(go_rfc3339(&got), "2026-03-29T03:30:00+02:00");
    }

    #[test]
    fn rfc3339_keeps_offset() {
        let t = parse_rfc3339("2026-09-01T10:00:00+08:00").unwrap();
        assert_eq!(go_rfc3339(&t), "2026-09-01T10:00:00+08:00");
        assert!(parse_rfc3339("2026-09-01T10:00:00").is_none());
        assert!(parse_rfc3339("2026-09-01T10:00:00z").is_none());
    }
}
