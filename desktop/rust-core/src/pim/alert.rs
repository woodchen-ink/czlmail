//! 事件与任务的提醒 (JSCalendar `alerts`)。

use std::collections::BTreeMap;

use jiff::{SignedDuration, ZonedDateTime};
use serde::Deserialize;

use super::datetime::{add, parse_rfc3339};
use super::duration::parse_duration;
use crate::gojson::null_default;

/// 服务器对象里的一条提醒, 只取用到的字段。
#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RawAlert {
    #[serde(default, deserialize_with = "null_default")]
    trigger: RawTrigger,
    #[serde(default, deserialize_with = "null_default")]
    acknowledged: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTrigger {
    #[serde(rename = "@type", default, deserialize_with = "null_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_default")]
    offset: String,
    #[serde(default, deserialize_with = "null_default")]
    relative_to: String,
    #[serde(default, deserialize_with = "null_default")]
    when: String,
}

/// 解析后的提醒。
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    /// 相对开始 (或 `relative_to_end` 时相对结束) 的偏移, 负数表示提前。
    pub offset: SignedDuration,
    pub relative_to_end: bool,
    /// 有值时为绝对时间触发。
    pub at: Option<ZonedDateTime>,
}

impl Alert {
    /// 提醒在某次发生上的触发时刻。
    pub fn fire_time(&self, start: &ZonedDateTime, end: &ZonedDateTime) -> ZonedDateTime {
        if let Some(at) = &self.at {
            return at.clone();
        }
        if self.relative_to_end {
            return add(end, self.offset);
        }
        add(start, self.offset)
    }
}

/// 解析 alerts 映射 (事件的 `alerts` 或日历的 `defaultAlertsWithTime`)。
/// 已确认 (acknowledged) 的提醒不再触发; JSON 读不懂时没有提醒。
pub fn parse_alerts(raw: &str) -> Vec<Alert> {
    match serde_json::from_str::<Option<BTreeMap<String, RawAlert>>>(raw) {
        Ok(m) => convert_alerts(&m.unwrap_or_default()),
        Err(_) => Vec::new(),
    }
}

/// 按键的字典序输出 (Go 按 map 的随机顺序)。
pub(super) fn convert_alerts(m: &BTreeMap<String, RawAlert>) -> Vec<Alert> {
    let mut out = Vec::new();
    for a in m.values() {
        if !a.acknowledged.is_empty() {
            continue;
        }
        match a.trigger.kind.as_str() {
            "AbsoluteTrigger" => {
                if let Some(at) = parse_rfc3339(&a.trigger.when) {
                    out.push(Alert {
                        offset: SignedDuration::ZERO,
                        relative_to_end: false,
                        at: Some(at),
                    });
                }
            }
            "" | "OffsetTrigger" => {
                let neg = a.trigger.offset.starts_with('-');
                let Ok(d) = parse_duration(a.trigger.offset.trim_start_matches(['+', '-'])) else {
                    continue;
                };
                out.push(Alert {
                    offset: if neg { -d } else { d },
                    relative_to_end: a.trigger.relative_to == "end",
                    at: None,
                });
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_offset_and_absolute_triggers() {
        let alerts = parse_alerts(
            r#"{
                "a": {"trigger": {"@type": "OffsetTrigger", "offset": "-PT15M"}},
                "b": {"trigger": {"offset": "PT1H", "relativeTo": "end"}},
                "c": {"trigger": {"@type": "AbsoluteTrigger", "when": "2026-09-01T08:00:00Z"}},
                "d": {"trigger": {"offset": "-PT5M"}, "acknowledged": "2026-09-01T07:00:00Z"},
                "e": {"trigger": {"offset": "soon"}}
            }"#,
        );
        assert_eq!(alerts.len(), 3);
        assert_eq!(alerts[0].offset, SignedDuration::from_mins(-15));
        assert!(!alerts[0].relative_to_end);
        assert!(alerts[1].relative_to_end);
        let start = parse_rfc3339("2026-09-01T10:00:00Z").unwrap();
        let end = parse_rfc3339("2026-09-01T11:00:00Z").unwrap();
        assert_eq!(
            alerts[0].fire_time(&start, &end).timestamp(),
            parse_rfc3339("2026-09-01T09:45:00Z").unwrap().timestamp()
        );
        assert_eq!(
            alerts[1].fire_time(&start, &end).timestamp(),
            parse_rfc3339("2026-09-01T12:00:00Z").unwrap().timestamp()
        );
        assert_eq!(
            alerts[2].fire_time(&start, &end).timestamp(),
            parse_rfc3339("2026-09-01T08:00:00Z").unwrap().timestamp()
        );
        assert!(parse_alerts("not json").is_empty());
    }
}
