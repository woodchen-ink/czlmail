//! JSCalendar 重复规则 → iCalendar RRULE 文本 (RFC 5545 §3.3.10), 交给只认 RRULE 的一方 (Android 系统日历)。

use std::fmt::Write as _;

use jiff::tz::TimeZone;

use super::datetime::parse_local_in;
use super::event::RecurrenceRule;

/// 写成 `FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE` 这样的 RRULE 值 (不带 `RRULE:` 前缀)。
///
/// `tz` 是事件的时区: JSCalendar 的 `until` 是事件时区的墙上时间, RRULE 的 UNTIL 写成 UTC。
/// 写不出来时返回 `None`: 非公历 (`rscale`, 如农历)、闰月 (`byMonth` 的 `5L`)、不认识的频率或星期。
pub fn to_rrule(rule: &RecurrenceRule, tz: &TimeZone) -> Option<String> {
    if !rule.rscale.is_empty() && !rule.rscale.eq_ignore_ascii_case("gregorian") {
        return None;
    }
    let freq = match rule.frequency.to_ascii_lowercase().as_str() {
        "yearly" => "YEARLY",
        "monthly" => "MONTHLY",
        "weekly" => "WEEKLY",
        "daily" => "DAILY",
        "hourly" => "HOURLY",
        "minutely" => "MINUTELY",
        "secondly" => "SECONDLY",
        _ => return None,
    };
    let mut out = format!("FREQ={freq}");
    if rule.interval > 1 {
        let _ = write!(out, ";INTERVAL={}", rule.interval);
    }
    // 两者都有时以 count 为准 (RFC 5545 不允许同时出现)。
    if rule.count > 0 {
        let _ = write!(out, ";COUNT={}", rule.count);
    } else if !rule.until.is_empty() {
        let until = parse_local_in(&rule.until, tz).ok()?;
        let utc = until.with_time_zone(TimeZone::UTC);
        let _ = write!(out, ";UNTIL={}", utc.strftime("%Y%m%dT%H%M%SZ"));
    }
    if !rule.first_day_of_week.is_empty() {
        let day = weekday(&rule.first_day_of_week)?;
        if day != "MO" {
            let _ = write!(out, ";WKST={day}");
        }
    }
    if !rule.by_day.is_empty() {
        let mut days = Vec::with_capacity(rule.by_day.len());
        for d in &rule.by_day {
            let day = weekday(&d.day)?;
            days.push(if d.nth_of_period == 0 {
                day.to_owned()
            } else {
                format!("{}{day}", d.nth_of_period)
            });
        }
        let _ = write!(out, ";BYDAY={}", days.join(","));
    }
    if !rule.by_month.is_empty() {
        let mut months = Vec::with_capacity(rule.by_month.len());
        for m in &rule.by_month {
            months.push(
                m.trim()
                    .parse::<u8>()
                    .ok()
                    .filter(|m| (1..=12).contains(m))?,
            );
        }
        push_numbers(&mut out, "BYMONTH", &months);
    }
    push_numbers(&mut out, "BYMONTHDAY", &rule.by_month_day);
    push_numbers(&mut out, "BYYEARDAY", &rule.by_year_day);
    push_numbers(&mut out, "BYWEEKNO", &rule.by_week_no);
    push_numbers(&mut out, "BYHOUR", &rule.by_hour);
    push_numbers(&mut out, "BYMINUTE", &rule.by_minute);
    push_numbers(&mut out, "BYSECOND", &rule.by_second);
    push_numbers(&mut out, "BYSETPOS", &rule.by_set_position);
    Some(out)
}

fn weekday(day: &str) -> Option<&'static str> {
    Some(match day.to_ascii_lowercase().as_str() {
        "mo" => "MO",
        "tu" => "TU",
        "we" => "WE",
        "th" => "TH",
        "fr" => "FR",
        "sa" => "SA",
        "su" => "SU",
        _ => return None,
    })
}

fn push_numbers<T: ToString>(out: &mut String, name: &str, values: &[T]) {
    if values.is_empty() {
        return;
    }
    let list: Vec<String> = values.iter().map(ToString::to_string).collect();
    let _ = write!(out, ";{name}={}", list.join(","));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pim::parse_event;

    fn rule(json: &str) -> RecurrenceRule {
        parse_event(&format!(r#"{{"recurrenceRule":{json}}}"#))
            .unwrap()
            .recurrence_rule
            .unwrap()
    }

    #[test]
    fn common_rules() {
        let utc = TimeZone::UTC;
        assert_eq!(
            to_rrule(&rule(r#"{"frequency":"daily"}"#), &utc).unwrap(),
            "FREQ=DAILY"
        );
        assert_eq!(
            to_rrule(
                &rule(
                    r#"{"frequency":"weekly","interval":2,"byDay":[{"day":"mo"},{"day":"we"}],"count":10}"#
                ),
                &utc
            )
            .unwrap(),
            "FREQ=WEEKLY;INTERVAL=2;COUNT=10;BYDAY=MO,WE"
        );
        assert_eq!(
            to_rrule(
                &rule(
                    r#"{"frequency":"monthly","byDay":[{"day":"fr","nthOfPeriod":-1}],"firstDayOfWeek":"su"}"#
                ),
                &utc
            )
            .unwrap(),
            "FREQ=MONTHLY;WKST=SU;BYDAY=-1FR"
        );
        assert_eq!(
            to_rrule(
                &rule(r#"{"frequency":"yearly","byMonth":["2"],"byMonthDay":[28,-1]}"#),
                &utc
            )
            .unwrap(),
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=28,-1"
        );
    }

    #[test]
    fn until_is_written_in_utc() {
        let prague = TimeZone::get("Europe/Prague").unwrap();
        let r = rule(r#"{"frequency":"daily","until":"2026-07-01T09:00:00"}"#);
        assert_eq!(
            to_rrule(&r, &prague).unwrap(),
            "FREQ=DAILY;UNTIL=20260701T070000Z"
        );
        assert_eq!(
            to_rrule(&r, &TimeZone::UTC).unwrap(),
            "FREQ=DAILY;UNTIL=20260701T090000Z"
        );
    }

    #[test]
    fn unsupported_rules_are_refused() {
        let utc = TimeZone::UTC;
        for json in [
            r#"{"frequency":"yearly","rscale":"chinese"}"#,
            r#"{"frequency":"yearly","byMonth":["5L"]}"#,
            r#"{"frequency":"fortnightly"}"#,
            r#"{"frequency":"weekly","byDay":[{"day":"xx"}]}"#,
            r#"{"frequency":"daily","until":"soon"}"#,
        ] {
            assert_eq!(to_rrule(&rule(json), &utc), None, "{json}");
        }
        assert!(to_rrule(&rule(r#"{"frequency":"daily","rscale":"GREGORIAN"}"#), &utc).is_some());
    }
}
