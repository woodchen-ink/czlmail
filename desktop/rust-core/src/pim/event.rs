//! JSCalendar Event / Task 中本客户端用到的字段。其余字段保留在原始 JSON 里。

use std::collections::BTreeMap;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, ZonedDateTime};
use serde::Deserialize;
use serde_json::value::RawValue;

use super::PimError;
use super::alert::{Alert, RawAlert, convert_alerts};
use super::datetime::parse_local_in;
use super::duration::parse_duration;
use crate::gojson::null_default;

/// 事件或任务。Stalwart 把任务 (VTODO) 也放在 CalendarEvent 里。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    #[serde(rename = "@type", default, deserialize_with = "null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub uid: String,
    #[serde(default, deserialize_with = "null_default")]
    pub calendar_ids: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_default")]
    pub start: String,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub duration: String,
    #[serde(default, deserialize_with = "null_default")]
    pub show_without_time: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub status: String,
    #[serde(default, deserialize_with = "null_default")]
    pub updated: String,
    #[serde(default, deserialize_with = "null_default")]
    locations: BTreeMap<String, Location>,
    #[serde(default, deserialize_with = "null_default")]
    pub recurrence_rules: Vec<RecurrenceRule>,
    /// JSCalendar 2.0 草案的单数写法, Stalwart 只认这个。
    #[serde(default)]
    pub recurrence_rule: Option<RecurrenceRule>,
    /// 单次覆盖, 键是该次原始开始的 LocalDateTime, 值保持原文 (JSON Pointer 补丁)。
    #[serde(default, deserialize_with = "null_default")]
    pub recurrence_overrides: BTreeMap<String, Box<RawValue>>,
    #[serde(default, deserialize_with = "null_default")]
    alerts: BTreeMap<String, RawAlert>,
    /// 为真时忽略 `alerts`, 改用所属日历的默认提醒。
    #[serde(default, deserialize_with = "null_default")]
    pub use_default_alerts: bool,

    // 任务专有字段。
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub progress: Option<String>,
    #[serde(default)]
    pub percent_complete: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub priority: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Location {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
}

/// 重复规则里的星期项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NDay {
    #[serde(default, deserialize_with = "null_default")]
    pub day: String,
    #[serde(default, deserialize_with = "null_default")]
    pub nth_of_period: i64,
}

/// JSCalendar 的重复规则。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurrenceRule {
    #[serde(default, deserialize_with = "null_default")]
    pub frequency: String,
    #[serde(default, deserialize_with = "null_default")]
    pub interval: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub rscale: String,
    #[serde(default, deserialize_with = "null_default")]
    pub first_day_of_week: String,
    #[serde(default, deserialize_with = "null_default")]
    pub by_day: Vec<NDay>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_month_day: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_month: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_year_day: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_week_no: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_hour: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_minute: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_second: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub by_set_position: Vec<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub count: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub until: String,
}

/// 解析事件或任务。
pub fn parse_event(raw: &str) -> Result<Event, PimError> {
    serde_json::from_str(raw).map_err(PimError::DecodeEvent)
}

impl Event {
    /// 对象是任务而不是事件。CalDAV 客户端 (如 Thunderbird) 建的任务可能没有
    /// `@type=Task`, 按任务专有字段识别 (RFC 8984 §5.2 这些字段只属于 Task)。
    pub fn is_task(&self) -> bool {
        if self.kind.eq_ignore_ascii_case("task") {
            return true;
        }
        let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
        self.kind != "Event"
            && (set(&self.progress) || set(&self.due) || self.percent_complete.is_some())
    }

    /// 第一个地点名称 (按键排序)。
    pub fn location(&self) -> String {
        self.locations
            .values()
            .map(|l| l.name.trim())
            .find(|n| !n.is_empty())
            .unwrap_or_default()
            .to_owned()
    }

    /// 所属日历 id, 已排序。
    pub fn calendar_id_list(&self) -> Vec<String> {
        self.calendar_ids
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// 事件时区。没有时区 (浮动时间) 或是全天事件时按本机时区显示:
    /// 全天事件的"9 月 16 日"在任何时区都应当是 9 月 16 日, 不能换算。
    pub fn loc(&self) -> TimeZone {
        let name = match self.time_zone.as_deref() {
            Some(name) if !self.show_without_time && !name.is_empty() => name,
            _ => return TimeZone::system(),
        };
        // Go `time.LoadLocation`: "Local" 是本机时区, 认不出的名字也退回本机时区。
        if name == "Local" {
            return TimeZone::system();
        }
        TimeZone::get(name).unwrap_or_else(|_| TimeZone::system())
    }

    /// 事件或任务自带的提醒 (已确认的除外)。
    pub fn alert_list(&self) -> Vec<Alert> {
        convert_alerts(&self.alerts)
    }

    /// 带着提醒定义 (含已确认、读不懂的): 有定义就按它们来, 一条都不生效时也不该改用默认提醒。
    pub fn has_alerts(&self) -> bool {
        !self.alerts.is_empty()
    }

    /// 任务已完成或已取消: 这样的任务不再提醒。
    pub fn done(&self) -> bool {
        matches!(self.progress.as_deref(), Some("completed" | "cancelled"))
    }

    /// 首次发生的开始时间。
    pub fn start_time(&self) -> Result<ZonedDateTime, PimError> {
        parse_local_in(&self.start, &self.loc())
    }

    /// 持续时间。全天事件缺省一天, 其余缺省为零 (RFC 8984 的默认值)。
    pub fn duration_value(&self) -> SignedDuration {
        if !self.duration.is_empty()
            && let Ok(d) = parse_duration(&self.duration)
        {
            return d;
        }
        if self.show_without_time {
            return SignedDuration::from_hours(24);
        }
        SignedDuration::ZERO
    }

    /// 合并单数与复数两种写法的重复规则。
    pub fn rules(&self) -> Vec<&RecurrenceRule> {
        self.recurrence_rules
            .iter()
            .chain(self.recurrence_rule.as_ref())
            .collect()
    }

    /// 事件是否重复。
    pub fn is_recurring(&self) -> bool {
        !self.rules().is_empty() || !self.recurrence_overrides.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_fields_like_go() {
        let e = parse_event(
            r#"{"id":"n","title":null,"timeZone":null,"locations":null,"recurrenceRule":null,
                "calendarIds":{"b":true,"a":true,"c":false},"due":"2026-01-01T00:00:00"}"#,
        )
        .unwrap();
        assert_eq!(e.title, "");
        assert!(e.time_zone.is_none());
        assert!(!e.is_recurring());
        assert_eq!(e.calendar_id_list(), ["a", "b"]);
        assert!(e.is_task());
    }

    #[test]
    fn location_takes_first_by_key() {
        let e =
            parse_event(r#"{"locations":{"b":{"name":"B"},"a":{"name":"  "},"c":{"name":"C"}}}"#)
                .unwrap();
        assert_eq!(e.location(), "B");
    }
}
