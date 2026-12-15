//! ISO 8601 持续时间 (JSCalendar 只用到 W/D/H/M/S)。
//!
//! 数值换算照搬 Go 版: 各段先按 float64 算出小时 / 分钟数再截断成整数, 秒可以带小数,
//! 结果是纳秒整数 (Go `time.Duration`)。

use std::sync::LazyLock;

use jiff::SignedDuration;
use regex::Regex;

use super::PimError;

const SECOND: i64 = 1_000_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;

/// Go 的 `\d` 只含 ASCII 数字, 这里写成 `[0-9]`。
static DURATION_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^P(?:([0-9]+)W)?(?:([0-9]+)D)?(?:T(?:([0-9]+)H)?(?:([0-9]+)M)?(?:([0-9]+(?:\.[0-9]+)?)S)?)?$")
        .inspect_err(|err| tracing::error!(%err, "pim: invalid duration regex"))
        .ok()
});

/// 解析 ISO 8601 持续时间。
pub fn parse_duration(s: &str) -> Result<SignedDuration, PimError> {
    let invalid = || PimError::InvalidDuration(s.to_owned());
    let re = DURATION_PATTERN.as_ref().ok_or_else(invalid)?;
    let upper = crate::gostrings::to_upper(s.trim());
    // 只有 "P" / "PT" 本身算错; 小写的 "p" "pt" 转成大写后能匹配, Go 版照样返回 0。
    let caps = re.captures(&upper).filter(|_| s != "P" && s != "PT");
    let caps = caps.ok_or_else(invalid)?;
    let num = |i: usize| -> f64 {
        caps.get(i)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // `as i64` 与 Go 的 float → int 转换一样向零截断; 乘法溢出按 Go 的整数回绕。
    let nanos = ((num(1) * 7.0 * 24.0) as i64)
        .wrapping_mul(HOUR)
        .wrapping_add(((num(2) * 24.0) as i64).wrapping_mul(HOUR))
        .wrapping_add((num(3) as i64).wrapping_mul(HOUR))
        .wrapping_add((num(4) as i64).wrapping_mul(MINUTE))
        .wrapping_add((num(5) * SECOND as f64) as i64);
    Ok(SignedDuration::from_nanos(nanos))
}

/// 生成 ISO 8601 持续时间, 用于写回服务器。不足一秒的部分舍去。
pub fn format_duration(d: SignedDuration) -> String {
    let mut d = i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
    if d <= 0 {
        return "PT0S".to_owned();
    }
    let days = d / (24 * HOUR);
    d -= days * 24 * HOUR;
    let h = d / HOUR;
    d -= h * HOUR;
    let m = d / MINUTE;
    d -= m * MINUTE;
    let sec = d / SECOND;

    let mut out = String::from("P");
    if days > 0 {
        out.push_str(&format!("{days}D"));
    }
    if h > 0 || m > 0 || sec > 0 {
        out.push('T');
        if h > 0 {
            out.push_str(&format!("{h}H"));
        }
        if m > 0 {
            out.push_str(&format!("{m}M"));
        }
        if sec > 0 {
            out.push_str(&format!("{sec}S"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: i64) -> SignedDuration {
        SignedDuration::from_millis(n)
    }

    #[test]
    fn test_parse_duration() {
        let hour = 3_600_000;
        for (input, want) in [
            ("PT1H", ms(hour)),
            ("P1D", ms(24 * hour)),
            ("P1W", ms(7 * 24 * hour)),
            ("PT1H30M", ms(90 * 60_000)),
            ("P1DT2H", ms(26 * hour)),
            ("PT0S", ms(0)),
            ("PT15M", ms(15 * 60_000)),
            ("PT1.5S", ms(1500)),
        ] {
            assert_eq!(
                parse_duration(input).unwrap(),
                want,
                "parse_duration({input:?})"
            );
        }
        assert!(
            parse_duration("1H").is_err(),
            "expected error for malformed duration"
        );
        assert_eq!(format_duration(ms(26 * hour + 30 * 60_000)), "P1DT2H30M");
    }

    // 期望值由 Go 版 ParseDuration / FormatDuration 生成。
    #[test]
    fn duration_edge_cases_like_go() {
        for (input, nanos) in [
            ("p", 0),
            ("pt", 0),
            ("P1DT", 86_400_000_000_000),
            ("PT1.25S", 1_250_000_000),
            ("PT0.0000000015S", 1),
            ("P2W3DT4H5M6.5S", 1_483_506_500_000_000),
            ("pt1h", 3_600_000_000_000),
        ] {
            assert_eq!(
                parse_duration(input).unwrap(),
                SignedDuration::from_nanos(nanos),
                "parse_duration({input:?})"
            );
        }
        assert!(parse_duration("P").is_err());
        assert!(parse_duration("PT").is_err());
        assert_eq!(format_duration(SignedDuration::from_secs(90)), "PT1M30S");
        assert_eq!(format_duration(SignedDuration::from_hours(48)), "P2D");
        assert_eq!(format_duration(ms(1500)), "PT1S");
        assert_eq!(format_duration(SignedDuration::from_nanos(-1)), "PT0S");
    }
}
