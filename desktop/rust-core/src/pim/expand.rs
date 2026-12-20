//! 把事件展开成具体的发生次, 以及范围索引用的起止时间。

use std::collections::BTreeMap;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ZonedDateTime};
use serde::Serialize;
use serde_json::value::RawValue;

use super::PimError;
use super::alert::Alert;
use super::datetime::{add, format_local, parse_local_in, serialize_go_time};
use super::duration::parse_duration;
use super::event::Event;
use super::recurrence::Recurrence;

/// 事件的一次具体发生。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Occurrence {
    pub event_id: String,
    /// 该次在重复序列里的原始开始时间 (LocalDateTime), 非重复事件为空。
    /// 修改或删除"仅此一次"时以它为 recurrenceOverrides 的键。
    pub recurrence_id: String,
    pub title: String,
    pub location: String,
    #[serde(serialize_with = "serialize_go_time")]
    pub start: ZonedDateTime,
    #[serde(serialize_with = "serialize_go_time")]
    pub end: ZonedDateTime,
    pub all_day: bool,
    pub calendar_ids: Vec<String>,
    pub recurring: bool,
    pub status: String,
    /// 该次的提醒; `use_default_alerts` 为真时调用方应改用日历默认提醒。
    #[serde(skip)]
    pub alerts: Vec<Alert>,
    #[serde(skip)]
    pub use_default_alerts: bool,
}

/// 防止一条"每秒重复"的畸形规则在展开时耗尽内存。
const MAX_OCCURRENCES: usize = 5000;

const ONE_SECOND: SignedDuration = SignedDuration::from_secs(1);

impl Event {
    /// 与 [from, to) 有交集的全部发生次, 按开始时间排序。
    pub fn expand(&self, from: Timestamp, to: Timestamp) -> Result<Vec<Occurrence>, PimError> {
        let st = self.start_time()?;
        let dur = self.duration_value();
        let loc = self.loc();

        let base = Occurrence {
            event_id: self.id.clone(),
            recurrence_id: String::new(),
            title: self.title.clone(),
            location: self.location(),
            start: st.clone(),
            end: add(&st, dur),
            all_day: self.show_without_time,
            calendar_ids: self.calendar_id_list(),
            recurring: self.is_recurring(),
            status: self.status.clone(),
            alerts: self.alert_list(),
            use_default_alerts: self.use_default_alerts,
        };

        if !self.is_recurring() {
            return Ok(if overlaps(&base, from, to) {
                vec![base]
            } else {
                Vec::new()
            });
        }

        // 先收集规则生成的原始开始时间 (以 LocalDateTime 为键去重), 再叠加覆盖项。
        let mut starts: BTreeMap<String, ZonedDateTime> = BTreeMap::new();
        starts.insert(self.start.clone(), st.clone());
        // 向前多取一个持续时间: 开始于区间之前、结束于区间之内的也要算。
        let after = from
            .checked_sub(dur)
            .and_then(|t| t.checked_sub(ONE_SECOND))
            .unwrap_or(from);
        for rule in self.rules() {
            let Some(r) = Recurrence::new(rule, &st) else {
                continue;
            };
            for t in r.between(after, to).take(MAX_OCCURRENCES) {
                starts.insert(format_local(&t), t);
            }
        }
        for key in self.recurrence_overrides.keys() {
            if starts.contains_key(key) {
                continue;
            }
            if let Ok(t) = parse_local_in(key, &loc) {
                starts.insert(key.clone(), t);
            }
        }

        let mut out = Vec::new();
        for (key, t) in starts {
            let mut occ = base.clone();
            occ.end = add(&t, dur);
            occ.start = t;
            if let Some(patch) = self.recurrence_overrides.get(&key)
                && !apply_override(&mut occ, patch, &loc)
            {
                continue;
            }
            occ.recurrence_id = key;
            if overlaps(&occ, from, to) {
                out.push(occ);
            }
        }
        out.sort_by(|a, b| a.start.cmp(&b.start));
        Ok(out)
    }

    /// 范围索引用的 [start, end] UTC 秒。无限重复的事件 end 为 `None`。
    pub fn span(&self) -> Result<(i64, Option<i64>), PimError> {
        let st = self.start_time()?;
        let dur = self.duration_value();
        let mut last = st.clone();
        for rule in self.rules() {
            if rule.count == 0 && rule.until.is_empty() {
                return Ok((st.timestamp().as_second(), None));
            }
            // Go 版在 until 读不懂或 count 为负时会一直算到 290 年后; 这里直接按无限重复处理。
            let Some(r) = Recurrence::new(rule, &st).filter(Recurrence::bounded) else {
                return Ok((st.timestamp().as_second(), None));
            };
            if let Some(t) = r.all().pop()
                && t > last
            {
                last = t;
            }
        }
        // 覆盖项里可能把某次挪到更晚, 或追加了规则之外的日期。
        let loc = self.loc();
        for key in self.recurrence_overrides.keys() {
            if let Ok(t) = parse_local_in(key, &loc)
                && t > last
            {
                last = t;
            }
        }
        let end = add(&last, dur).timestamp().as_second();
        Ok((st.timestamp().as_second(), Some(end)))
    }

    /// 任务在 [from, to] 内的截止时刻: 重复的任务按截止时间展开 (规则与覆盖项同事件),
    /// 不重复的只有一个。
    pub fn due_times(
        &self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<ZonedDateTime>, PimError> {
        let Some(due) = self.due.as_deref().filter(|d| !d.is_empty()) else {
            return Ok(Vec::new());
        };
        let mut c = self.clone();
        c.start = due.to_owned();
        c.duration = "PT0S".to_owned();
        let occs = c.expand(
            from.checked_sub(ONE_SECOND).unwrap_or(from),
            to.checked_add(ONE_SECOND).unwrap_or(to),
        )?;
        let mut out: Vec<ZonedDateTime> = occs
            .into_iter()
            .map(|o| o.start)
            .filter(|s| s.timestamp() >= from && s.timestamp() <= to)
            .collect();
        out.sort();
        Ok(out)
    }

    /// 重复事件的覆盖项: 逐个给出该次的原始开始与覆盖后的样子 (`None` 表示这一次被排除), 按原始开始排序。
    /// 本地时间按 `loc` 解读, 供需要的时区与 [`Event::loc`] 不同的调用方 (系统日历把全天事件放在 UTC)。
    /// 键读不懂的覆盖项略过。
    pub fn overrides_in(&self, loc: &TimeZone) -> Vec<(ZonedDateTime, Option<Occurrence>)> {
        let dur = self.duration_value();
        let mut out = Vec::with_capacity(self.recurrence_overrides.len());
        for (key, patch) in &self.recurrence_overrides {
            let Ok(original) = parse_local_in(key, loc) else {
                continue;
            };
            let mut occ = Occurrence {
                event_id: self.id.clone(),
                recurrence_id: key.clone(),
                title: self.title.clone(),
                location: self.location(),
                start: original.clone(),
                end: add(&original, dur),
                all_day: self.show_without_time,
                calendar_ids: self.calendar_id_list(),
                recurring: true,
                status: self.status.clone(),
                alerts: Vec::new(),
                use_default_alerts: self.use_default_alerts,
            };
            let kept = apply_override(&mut occ, patch, loc);
            out.push((original, kept.then_some(occ)));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// 应用单次覆盖, 返回 `false` 表示该次被排除。
/// 只处理顶层的常用属性; 深层 JSON Pointer 补丁 (如参与人状态) 不影响日程显示。
///
/// 字符串属性的读法照搬 Go: 同一个变量依次解 title / duration / start, `null` 不改变它,
/// 类型不对时保留上一个值。
fn apply_override(occ: &mut Occurrence, patch: &RawValue, loc: &TimeZone) -> bool {
    let Ok(p) = serde_json::from_str::<BTreeMap<String, &RawValue>>(patch.get()) else {
        return true;
    };
    if let Some(v) = p.get("excluded")
        && let Ok(Some(true)) = serde_json::from_str::<Option<bool>>(v.get())
    {
        return false;
    }
    let mut dur = occ.end.timestamp().duration_since(occ.start.timestamp());
    let mut s = String::new();
    if let Some(v) = p.get("title")
        && read_string(v, &mut s)
    {
        occ.title.clone_from(&s);
    }
    if let Some(v) = p.get("duration")
        && read_string(v, &mut s)
        && let Ok(d) = parse_duration(&s)
    {
        dur = d;
    }
    if let Some(v) = p.get("start")
        && read_string(v, &mut s)
        && let Ok(t) = parse_local_in(&s, loc)
    {
        occ.start = t;
    }
    occ.end = add(&occ.start, dur);
    true
}

/// Go `json.Unmarshal(v, &s)` 的效果: 字符串写入 `s`, `null` 成功但不改动, 其它类型失败。
fn read_string(v: &RawValue, s: &mut String) -> bool {
    match serde_json::from_str::<Option<String>>(v.get()) {
        Ok(Some(value)) => {
            *s = value;
            true
        }
        Ok(None) => true,
        Err(_) => false,
    }
}

fn overlaps(o: &Occurrence, from: Timestamp, to: Timestamp) -> bool {
    let start = o.start.timestamp();
    let mut end = o.end.timestamp();
    if end <= start {
        // 零时长事件按一个时刻处理。
        end = start.checked_add(ONE_SECOND).unwrap_or(start);
    }
    start < to && end > from
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pim::datetime::go_rfc3339;
    use crate::pim::parse_event;
    use jiff::civil::date;

    fn tz(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    fn at(tz: &TimeZone, y: i16, m: i8, d: i8) -> Timestamp {
        date(y, m, d)
            .at(0, 0, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp()
    }

    fn at_hm(tz: &TimeZone, y: i16, m: i8, d: i8, h: i8, mi: i8) -> Timestamp {
        date(y, m, d)
            .at(h, mi, 0, 0)
            .to_zoned_datetime(tz.clone())
            .unwrap()
            .timestamp()
    }

    #[test]
    fn test_expand_weekly_with_overrides() {
        let raw = r#"{
            "id": "e1", "title": "周会", "start": "2026-09-07T10:00:00", "timeZone": "Asia/Shanghai",
            "duration": "PT1H", "calendarIds": {"b": true},
            "recurrenceRules": [{"@type": "RecurrenceRule", "frequency": "weekly", "byDay": [{"day": "mo"}], "count": 4}],
            "recurrenceOverrides": {
                "2026-09-14T10:00:00": {"excluded": true},
                "2026-09-21T10:00:00": {"title": "周会(改期)", "start": "2026-09-22T15:00:00"}
            }
        }"#;
        let e = parse_event(raw).unwrap();
        let sh = tz("Asia/Shanghai");
        let occ = e.expand(at(&sh, 2026, 9, 1), at(&sh, 2026, 10, 1)).unwrap();
        assert_eq!(occ.len(), 3, "got {occ:#?}");
        assert_eq!(occ[1].title, "周会(改期)");
        assert_eq!(occ[1].start.with_time_zone(sh.clone()).hour(), 15);
        assert_eq!(occ[1].recurrence_id, "2026-09-21T10:00:00");
        assert_eq!(occ[2].start.timestamp(), at_hm(&sh, 2026, 9, 28, 10, 0));

        let (start, end) = e.span().unwrap();
        let end = end.unwrap();
        assert_eq!(start, at_hm(&sh, 2026, 9, 7, 10, 0).as_second());
        assert!(
            end >= at_hm(&sh, 2026, 9, 28, 11, 0).as_second(),
            "span = {start}..{end}"
        );
    }

    #[test]
    fn test_expand_all_day_and_open_ended() {
        let local = TimeZone::system();
        let e = parse_event(
            r#"{"id":"h","title":"立夏","start":"2024-05-05T00:00:00","showWithoutTime":true}"#,
        )
        .unwrap();
        let occ = e
            .expand(at(&local, 2024, 5, 1), at(&local, 2024, 6, 1))
            .unwrap();
        assert_eq!(occ.len(), 1, "all-day: {occ:#?}");
        assert!(occ[0].all_day);
        assert_eq!(
            occ[0]
                .end
                .timestamp()
                .duration_since(occ[0].start.timestamp()),
            SignedDuration::from_hours(24)
        );

        let daily = parse_event(
            r#"{"id":"d","title":"站会","start":"2026-01-01T09:00:00","timeZone":"UTC","duration":"PT15M",
            "recurrenceRules":[{"frequency":"daily"}]}"#,
        )
        .unwrap();
        assert_eq!(
            daily.span().unwrap().1,
            None,
            "open-ended rule should have nil end"
        );
        let utc = TimeZone::UTC;
        let occ = daily
            .expand(at(&utc, 2026, 9, 1), at(&utc, 2026, 9, 8))
            .unwrap();
        assert_eq!(occ.len(), 7, "daily over a week");
    }

    /// Stalwart 返回单数的 recurrenceRule。
    #[test]
    fn test_expand_singular_rule() {
        let e = parse_event(
            r#"{"id":"s","title":"x","start":"2030-01-01T10:00:00","timeZone":"Asia/Shanghai","duration":"PT1H",
            "recurrenceRule":{"frequency":"weekly","byDay":[{"day":"mo"}],"until":"2030-03-01T00:00:00"},
            "recurrenceOverrides":{"2030-01-07T10:00:00":{"excluded":true}}}"#,
        )
        .unwrap();
        let sh = tz("Asia/Shanghai");
        let occ = e.expand(at(&sh, 2030, 1, 1), at(&sh, 2030, 2, 1)).unwrap();
        // 1/1 本身 (周二) + 1/14, 1/21, 1/28 (1/7 被排除)
        assert_eq!(occ.len(), 4, "got {occ:#?}");
        assert!(
            e.span().unwrap().1.is_some(),
            "until rule should be bounded"
        );
    }

    /// 一行: 覆盖项键、开始与结束 (Go MarshalJSON 的文本)。
    fn dump(occ: &[Occurrence]) -> Vec<String> {
        occ.iter()
            .map(|o| {
                format!(
                    "{} {} {}",
                    o.recurrence_id,
                    go_rfc3339(&o.start),
                    go_rfc3339(&o.end)
                )
            })
            .collect()
    }

    // 以下期望值由 Go 版 (rrule-go) 对同样的输入生成, 覆盖夏令时开始与结束的边界。
    #[test]
    fn dst_gap_weekly_like_go() {
        let ny = tz("America/New_York");
        let e = parse_event(
            r#"{"id":"g","title":"t","start":"2026-03-01T02:30:00","timeZone":"America/New_York","duration":"PT1H",
            "recurrenceRule":{"frequency":"weekly","count":4}}"#,
        )
        .unwrap();
        let occ = e.expand(at(&ny, 2026, 3, 1), at(&ny, 2026, 3, 31)).unwrap();
        assert_eq!(
            dump(&occ),
            [
                "2026-03-01T02:30:00 2026-03-01T02:30:00-05:00 2026-03-01T03:30:00-05:00",
                "2026-03-08T01:30:00 2026-03-08T01:30:00-05:00 2026-03-08T03:30:00-04:00",
                "2026-03-15T02:30:00 2026-03-15T02:30:00-04:00 2026-03-15T03:30:00-04:00",
                "2026-03-22T02:30:00 2026-03-22T02:30:00-04:00 2026-03-22T03:30:00-04:00",
            ]
        );
        assert_eq!(e.span().unwrap(), (1_772_350_200, Some(1_774_164_600)));
    }

    #[test]
    fn dst_fold_daily_like_go() {
        let ny = tz("America/New_York");
        let e = parse_event(
            r#"{"id":"f","title":"t","start":"2026-10-30T01:30:00","timeZone":"America/New_York","duration":"PT30M",
            "recurrenceRule":{"frequency":"daily","until":"2026-11-03T00:00:00"}}"#,
        )
        .unwrap();
        let occ = e
            .expand(at(&ny, 2026, 10, 29), at(&ny, 2026, 11, 5))
            .unwrap();
        assert_eq!(
            dump(&occ),
            [
                "2026-10-30T01:30:00 2026-10-30T01:30:00-04:00 2026-10-30T02:00:00-04:00",
                "2026-10-31T01:30:00 2026-10-31T01:30:00-04:00 2026-10-31T02:00:00-04:00",
                "2026-11-01T01:30:00 2026-11-01T01:30:00-04:00 2026-11-01T01:00:00-05:00",
                "2026-11-02T01:30:00 2026-11-02T01:30:00-05:00 2026-11-02T02:00:00-05:00",
            ]
        );
        assert_eq!(e.span().unwrap(), (1_793_338_200, Some(1_793_602_800)));
    }

    #[test]
    fn dst_prague_with_override_into_gap_like_go() {
        let pr = tz("Europe/Prague");
        let e = parse_event(
            r#"{"id":"p","title":"t","start":"2026-03-27T09:00:00","timeZone":"Europe/Prague","duration":"PT1H",
            "recurrenceRules":[{"frequency":"daily","count":4}],
            "recurrenceOverrides":{"2026-03-29T09:00:00":{"start":"2026-03-29T02:30:00"}}}"#,
        )
        .unwrap();
        let occ = e.expand(at(&pr, 2026, 3, 1), at(&pr, 2026, 4, 30)).unwrap();
        assert_eq!(
            dump(&occ),
            [
                "2026-03-27T09:00:00 2026-03-27T09:00:00+01:00 2026-03-27T10:00:00+01:00",
                "2026-03-28T09:00:00 2026-03-28T09:00:00+01:00 2026-03-28T10:00:00+01:00",
                "2026-03-29T09:00:00 2026-03-29T03:30:00+02:00 2026-03-29T04:30:00+02:00",
                "2026-03-30T09:00:00 2026-03-30T09:00:00+02:00 2026-03-30T10:00:00+02:00",
            ]
        );
        assert_eq!(e.span().unwrap(), (1_774_598_400, Some(1_774_857_600)));
    }

    #[test]
    fn dst_hourly_gap_like_go() {
        let ny = tz("America/New_York");
        let e = parse_event(
            r#"{"id":"h","title":"t","start":"2026-03-08T00:00:00","timeZone":"America/New_York",
            "recurrenceRule":{"frequency":"hourly","count":5}}"#,
        )
        .unwrap();
        let occ = e.expand(at(&ny, 2026, 3, 7), at(&ny, 2026, 3, 9)).unwrap();
        // 02:00 落成 01:00 EST, 与 01:00 同键合并, 只剩 4 次。
        assert_eq!(
            dump(&occ),
            [
                "2026-03-08T00:00:00 2026-03-08T00:00:00-05:00 2026-03-08T00:00:00-05:00",
                "2026-03-08T01:00:00 2026-03-08T01:00:00-05:00 2026-03-08T01:00:00-05:00",
                "2026-03-08T03:00:00 2026-03-08T03:00:00-04:00 2026-03-08T03:00:00-04:00",
                "2026-03-08T04:00:00 2026-03-08T04:00:00-04:00 2026-03-08T04:00:00-04:00",
            ]
        );
        assert_eq!(e.span().unwrap(), (1_772_946_000, Some(1_772_956_800)));
    }

    #[test]
    fn until_before_start_like_go() {
        let utc = TimeZone::UTC;
        let e = parse_event(
            r#"{"id":"u","title":"t","start":"2026-03-08T10:00:00","timeZone":"UTC","duration":"PT1H",
            "recurrenceRule":{"frequency":"daily","until":"2026-03-01T00:00:00"}}"#,
        )
        .unwrap();
        let occ = e
            .expand(at(&utc, 2026, 3, 1), at(&utc, 2026, 3, 30))
            .unwrap();
        assert_eq!(
            dump(&occ),
            ["2026-03-08T10:00:00 2026-03-08T10:00:00Z 2026-03-08T11:00:00Z"]
        );
        assert_eq!(e.span().unwrap(), (1_772_964_000, Some(1_772_967_600)));
    }

    #[test]
    fn monthly_last_friday_across_dst_like_go() {
        let pr = tz("Europe/Prague");
        let e = parse_event(
            r#"{"id":"m","title":"t","start":"2026-01-30T18:00:00","timeZone":"Europe/Prague","duration":"PT2H",
            "recurrenceRule":{"frequency":"monthly","byDay":[{"day":"fr","nthOfPeriod":-1}],"count":6}}"#,
        )
        .unwrap();
        let occ = e.expand(at(&pr, 2026, 1, 1), at(&pr, 2026, 12, 1)).unwrap();
        assert_eq!(
            dump(&occ),
            [
                "2026-01-30T18:00:00 2026-01-30T18:00:00+01:00 2026-01-30T20:00:00+01:00",
                "2026-02-27T18:00:00 2026-02-27T18:00:00+01:00 2026-02-27T20:00:00+01:00",
                "2026-03-27T18:00:00 2026-03-27T18:00:00+01:00 2026-03-27T20:00:00+01:00",
                "2026-04-24T18:00:00 2026-04-24T18:00:00+02:00 2026-04-24T20:00:00+02:00",
                "2026-05-29T18:00:00 2026-05-29T18:00:00+02:00 2026-05-29T20:00:00+02:00",
                "2026-06-26T18:00:00 2026-06-26T18:00:00+02:00 2026-06-26T20:00:00+02:00",
            ]
        );
        assert_eq!(e.span().unwrap(), (1_769_792_400, Some(1_782_496_800)));
    }

    #[test]
    fn due_times_across_dst_like_go() {
        let task = parse_event(
            r#"{"id":"t","@type":"Task","title":"x","start":"2026-03-20T09:00:00","due":"2026-03-23T17:00:00",
            "timeZone":"Europe/Prague","recurrenceRule":{"frequency":"weekly","count":3}}"#,
        )
        .unwrap();
        let utc = TimeZone::UTC;
        let dues = task
            .due_times(at(&utc, 2026, 3, 1), at(&utc, 2026, 4, 30))
            .unwrap();
        let got: Vec<String> = dues.iter().map(go_rfc3339).collect();
        assert_eq!(
            got,
            [
                "2026-03-23T17:00:00+01:00",
                "2026-03-30T17:00:00+02:00",
                "2026-04-06T17:00:00+02:00",
            ]
        );
    }

    #[test]
    fn occurrence_json_like_go() {
        let e = parse_event(
            r#"{"id":"j","title":"t","start":"2026-09-07T10:00:00.25","timeZone":"Asia/Shanghai","duration":"PT1H"}"#,
        )
        .unwrap();
        let sh = tz("Asia/Shanghai");
        let occ = e.expand(at(&sh, 2026, 9, 1), at(&sh, 2026, 10, 1)).unwrap();
        assert_eq!(
            serde_json::to_string(&occ[0]).unwrap(),
            r#"{"eventId":"j","recurrenceId":"","title":"t","location":"","start":"2026-09-07T10:00:00.25+08:00","end":"2026-09-07T11:00:00.25+08:00","allDay":false,"calendarIds":[],"recurring":false,"status":""}"#
        );
    }
}
