//! 日程 → 系统日历里的一行 (Android `CalendarContract.Events` 的列, 见壳的 `SystemCalendars.java`)。
//!
//! 换算都在这里做 (时区、全天、重复规则、单次覆盖), 原生壳只管照着写列。几条约定:
//!
//! - 全天事件按系统日历的要求放在 UTC 零点, 时区写 `UTC`; 其余事件用事件自己的时区, 浮动时间用本机时区。
//! - 重复事件给 `rrule` 与 `duration`, 不给 `end` (系统日历对重复事件只认 DURATION); 写不成 RRULE 的规则
//!   (农历等) 丢掉, 该事件只剩第一次。
//! - 单次覆盖是 [`SystemException`]: 改过的那一次给新的起止, 删掉的那一次标 `cancelled`。
//! - 没有规则、只有覆盖项的事件 (iCalendar 的 RDATE) 把每个追加的日期当成单独的一行。
//! - 任务不进系统日历; 提醒也不写 (本程序自己弹通知, 写了系统日历会再弹一遍)。

use std::collections::HashSet;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, ZonedDateTime};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::pim::{datetime::add, parse_event, parse_local_in, to_rrule};

/// 换算规则的版本, 算进每行的哈希: 改了换算方式就加一, 已经写进系统的行会全部重写。
const MAPPING_VERSION: u32 = 1;

const DAY: i64 = 24 * 60 * 60;

/// 系统里的一个日历。`key` 是 `<账号>/<日历 id>`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SystemCalendar {
    pub(super) key: String,
    pub(super) name: String,
    /// 服务器给的颜色原文 (CSS 写法), 认不出时原生壳用默认色。
    pub(super) color: String,
}

/// 系统日历里的一个事件。时间是 Unix 毫秒。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SystemEvent {
    /// `<账号>/<日历 id>/<事件 id>`, 追加日期的行另加 `#<原始开始秒>`。
    pub(super) key: String,
    /// 所属日历的 `key`。
    pub(super) calendar: String,
    /// 其余字段的摘要; 原生壳比对它决定要不要重写这一行。
    pub(super) hash: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) location: String,
    pub(super) start: i64,
    /// 结束; 重复事件为 0 (用 `duration`)。
    pub(super) end: i64,
    /// RFC 5545 的持续时间 (`P3600S` / `P1D`), 只有重复事件给。
    pub(super) duration: String,
    pub(super) all_day: bool,
    pub(super) time_zone: String,
    /// 多条规则以换行分隔; 空为不重复。
    pub(super) rrule: String,
    /// confirmed / tentative / cancelled, 其它值按 confirmed。
    pub(super) status: String,
    pub(super) exceptions: Vec<SystemException>,
}

/// 重复事件里被改过或删掉的一次。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SystemException {
    /// 这一次原本的开始。
    pub(super) original: i64,
    pub(super) cancelled: bool,
    pub(super) title: String,
    pub(super) start: i64,
    pub(super) end: i64,
}

/// 把一个日历对象换成系统日历的行: 每个所属日历一行 (系统日历的事件只属于一个日历)。
/// 任务、读不懂的对象、不在 `calendars` (已知日历的 key) 里的日历不出行。
pub(super) fn system_events(
    account_id: &str,
    raw: &str,
    calendars: &HashSet<String>,
) -> Vec<SystemEvent> {
    let Ok(e) = parse_event(raw) else {
        return Vec::new();
    };
    if e.is_task() || e.id.is_empty() {
        return Vec::new();
    }
    let all_day = e.show_without_time;
    let tz = if all_day { TimeZone::UTC } else { e.loc() };
    let Ok(start) = parse_local_in(&e.start, &tz) else {
        return Vec::new();
    };
    let dur = if all_day {
        whole_days(e.duration_value())
    } else {
        e.duration_value().max(SignedDuration::ZERO)
    };
    let rules: Vec<String> = e
        .rules()
        .into_iter()
        .filter_map(|r| to_rrule(r, &tz))
        .collect();

    let mut base = SystemEvent {
        title: e.title.clone(),
        description: e.description.clone(),
        location: e.location(),
        start: millis(&start),
        all_day,
        time_zone: if all_day {
            "UTC".to_owned()
        } else {
            tz.iana_name().unwrap_or("UTC").to_owned()
        },
        status: e.status.to_ascii_lowercase(),
        ..SystemEvent::default()
    };
    // 追加的日期 (没有规则时): 各自一行, 键后缀是原始开始。
    let mut extra: Vec<(i64, SystemEvent)> = Vec::new();
    if rules.is_empty() {
        base.end = millis(&add(&start, dur));
        for (original, occ) in e.overrides_in(&tz) {
            let Some(occ) = occ.filter(|_| original != start) else {
                continue;
            };
            let mut row = base.clone();
            row.title = occ.title;
            row.start = millis(&occ.start);
            row.end = row.start + span_millis(&occ.start, &occ.end, all_day);
            extra.push((original.timestamp().as_second(), row));
        }
    } else {
        base.rrule = rules.join("\n");
        base.duration = if all_day {
            format!("P{}D", dur.as_secs() / DAY)
        } else {
            format!("P{}S", dur.as_secs())
        };
        base.exceptions = e
            .overrides_in(&tz)
            .into_iter()
            .map(|(original, occ)| match occ {
                Some(occ) => SystemException {
                    original: millis(&original),
                    cancelled: false,
                    title: occ.title,
                    start: millis(&occ.start),
                    end: millis(&occ.start) + span_millis(&occ.start, &occ.end, all_day),
                },
                None => SystemException {
                    original: millis(&original),
                    cancelled: true,
                    title: e.title.clone(),
                    start: millis(&original),
                    end: millis(&original) + dur.as_millis().try_into().unwrap_or(0),
                },
            })
            .collect();
    }

    let mut out = Vec::new();
    for cal in e.calendar_id_list() {
        let calendar = format!("{account_id}/{cal}");
        if !calendars.contains(&calendar) {
            continue;
        }
        let key = format!("{calendar}/{}", e.id);
        out.push(sealed(SystemEvent {
            key: key.clone(),
            calendar: calendar.clone(),
            ..base.clone()
        }));
        for (original, row) in &extra {
            out.push(sealed(SystemEvent {
                key: format!("{key}#{original}"),
                calendar: calendar.clone(),
                ..row.clone()
            }));
        }
    }
    out
}

fn millis(t: &ZonedDateTime) -> i64 {
    t.timestamp().as_millisecond()
}

/// 全天事件占整天: 不足一天按一天, 带零头的向上取整。
fn whole_days(d: SignedDuration) -> SignedDuration {
    let secs = d.as_secs().max(1);
    SignedDuration::from_secs((secs + DAY - 1) / DAY * DAY)
}

/// 一次发生的时长 (毫秒); 全天的取整天。
fn span_millis(start: &ZonedDateTime, end: &ZonedDateTime, all_day: bool) -> i64 {
    let d = end.timestamp().duration_since(start.timestamp());
    let d = if all_day {
        whole_days(d)
    } else {
        d.max(SignedDuration::ZERO)
    };
    d.as_millis().try_into().unwrap_or(0)
}

/// 填上哈希。
fn sealed(mut e: SystemEvent) -> SystemEvent {
    e.hash = row_hash(&e);
    e
}

/// 一行内容的摘要 (SHA-256 的前 16 个十六进制字符), 带上换算规则的版本。行里的 `hash` 字段要是空的。
pub(super) fn row_hash<T: Serialize>(row: &T) -> String {
    let mut h = Sha256::new();
    h.update(MAPPING_VERSION.to_le_bytes());
    h.update(serde_json::to_vec(row).unwrap_or_default());
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> HashSet<String> {
        ["a/c1".to_owned(), "a/c2".to_owned()].into()
    }

    fn rows(raw: &str) -> Vec<SystemEvent> {
        system_events("a", raw, &known())
    }

    /// 2026-03-02T09:00:00 在布拉格 (UTC+1) 的毫秒。
    const START: i64 = 1_772_438_400_000;
    const HOUR: i64 = 3_600_000;

    #[test]
    fn timed_event_uses_its_zone() {
        let got = rows(
            r#"{"id":"e1","calendarIds":{"c1":true},"title":"Standup","description":"notes",
                "locations":{"l":{"name":"Room 1"}},"start":"2026-03-02T09:00:00",
                "timeZone":"Europe/Prague","duration":"PT1H30M","status":"Tentative"}"#,
        );
        assert_eq!(got.len(), 1);
        let e = &got[0];
        assert_eq!((e.key.as_str(), e.calendar.as_str()), ("a/c1/e1", "a/c1"));
        assert_eq!(
            (e.title.as_str(), e.location.as_str()),
            ("Standup", "Room 1")
        );
        assert_eq!((e.start, e.end), (START, START + HOUR * 3 / 2));
        assert_eq!(e.time_zone, "Europe/Prague");
        assert_eq!(e.status, "tentative");
        assert!(!e.all_day && e.rrule.is_empty() && e.duration.is_empty());
        assert_eq!(e.hash.len(), 16);
    }

    #[test]
    fn all_day_event_sits_on_utc_midnight() {
        let got = rows(
            r#"{"id":"e2","calendarIds":{"c1":true},"start":"2026-03-02T00:00:00",
                "timeZone":"Europe/Prague","showWithoutTime":true,"duration":"P2D"}"#,
        );
        let e = &got[0];
        // 2026-03-02T00:00:00Z
        assert_eq!(e.start, 1_772_409_600_000);
        assert_eq!(e.end - e.start, 2 * DAY * 1000);
        assert!(e.all_day);
        assert_eq!(e.time_zone, "UTC");
        // 没写时长的全天事件占一天。
        let got = rows(
            r#"{"id":"e3","calendarIds":{"c1":true},"start":"2026-03-02T00:00:00","showWithoutTime":true}"#,
        );
        assert_eq!(got[0].end - got[0].start, DAY * 1000);
    }

    #[test]
    fn recurring_event_carries_rule_and_exceptions() {
        let got = rows(
            r#"{"id":"e4","calendarIds":{"c1":true},"title":"Weekly","start":"2026-03-02T09:00:00",
                "timeZone":"Europe/Prague","duration":"PT1H",
                "recurrenceRule":{"frequency":"weekly","count":5},
                "recurrenceOverrides":{
                    "2026-03-09T09:00:00":{"excluded":true},
                    "2026-03-16T09:00:00":{"title":"Moved","start":"2026-03-16T14:00:00","duration":"PT2H"}
                }}"#,
        );
        let e = &got[0];
        assert_eq!(e.rrule, "FREQ=WEEKLY;COUNT=5");
        assert_eq!((e.end, e.duration.as_str()), (0, "P3600S"));
        let week = 7 * DAY * 1000;
        assert_eq!(
            e.exceptions,
            vec![
                SystemException {
                    original: START + week,
                    cancelled: true,
                    title: "Weekly".into(),
                    start: START + week,
                    end: START + week + HOUR,
                },
                SystemException {
                    original: START + 2 * week,
                    cancelled: false,
                    title: "Moved".into(),
                    start: START + 2 * week + 5 * HOUR,
                    end: START + 2 * week + 7 * HOUR,
                },
            ]
        );
    }

    #[test]
    fn rule_that_cannot_be_written_leaves_a_single_event() {
        let got = rows(
            r#"{"id":"e5","calendarIds":{"c1":true},"start":"2026-03-02T09:00:00","timeZone":"Europe/Prague",
                "duration":"PT1H","recurrenceRule":{"frequency":"yearly","rscale":"chinese"}}"#,
        );
        assert_eq!(got.len(), 1);
        assert!(got[0].rrule.is_empty());
        assert_eq!(got[0].end, START + HOUR);
    }

    #[test]
    fn extra_dates_without_a_rule_become_rows() {
        let got = rows(
            r#"{"id":"e6","calendarIds":{"c1":true},"title":"Twice","start":"2026-03-02T09:00:00",
                "timeZone":"Europe/Prague","duration":"PT1H",
                "recurrenceOverrides":{"2026-03-05T09:00:00":{},"2026-03-06T09:00:00":{"excluded":true}}}"#,
        );
        let keys: Vec<&str> = got.iter().map(|e| e.key.as_str()).collect();
        let extra = (START + 3 * DAY * 1000) / 1000;
        assert_eq!(keys, ["a/c1/e6".to_owned(), format!("a/c1/e6#{extra}")]);
        assert_eq!(got[1].start, START + 3 * DAY * 1000);
        assert_eq!(got[1].end, got[1].start + HOUR);
        assert!(
            got.iter()
                .all(|e| e.rrule.is_empty() && e.exceptions.is_empty())
        );
    }

    #[test]
    fn one_row_per_known_calendar_and_no_tasks() {
        let got = rows(
            r#"{"id":"e7","calendarIds":{"c1":true,"c2":true,"gone":true,"off":false},"start":"2026-03-02T09:00:00"}"#,
        );
        let keys: Vec<&str> = got.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["a/c1/e7", "a/c2/e7"]);
        // 同一事件在两个日历里内容相同, 键不同, 哈希也不同 (键算在里面)。
        assert_ne!(got[0].hash, got[1].hash);

        assert!(rows(r#"{"@type":"Task","id":"t","calendarIds":{"c1":true},"start":"2026-03-02T09:00:00"}"#).is_empty());
        assert!(
            rows(r#"{"id":"t2","calendarIds":{"c1":true},"due":"2026-03-02T09:00:00"}"#).is_empty()
        );
        assert!(rows(r#"{"id":"bad","calendarIds":{"c1":true},"start":"whenever"}"#).is_empty());
        assert!(rows("not json").is_empty());
    }

    #[test]
    fn hash_follows_content() {
        let raw = |title: &str| {
            format!(
                r#"{{"id":"e8","calendarIds":{{"c1":true}},"title":"{title}","start":"2026-03-02T09:00:00","timeZone":"UTC"}}"#
            )
        };
        let (a, b, c) = (rows(&raw("A")), rows(&raw("A")), rows(&raw("B")));
        assert_eq!(a[0].hash, b[0].hash);
        assert_ne!(a[0].hash, c[0].hash);
    }
}
