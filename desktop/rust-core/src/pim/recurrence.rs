//! 重复规则的展开, 结果与 Go 版 (rrule-go) 一致。
//!
//! rrule 库在墙上时间里推算日期 (把墙上时间当 UTC 交给它), 每一个结果再按 Go `time.Date`
//! 的取法落到事件时区 ([`go_date`]); until 与 count 不交给库, 按 rrule-go 的顺序自己处理:
//! 先看是否超过 until (超过即结束), 再跳过早于开始的, 最后计数。这样夏令时边界上的
//! 每一次都与 Go 版落在同一时刻。
//!
//! 规则在 rrule-go 能展开、而 rrule 库校验更严 (如 WEEKLY 带 BYMONTHDAY) 时, 按不重复处理。

use chrono::{Month, NaiveDate, TimeZone as _};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use rrule::{Frequency, NWeekday, RRule, RRuleSet, Tz, Weekday};

use super::datetime::{go_date, parse_local_in};
use super::event::RecurrenceRule;

pub(super) struct Recurrence {
    /// 不含 until / count 的规则, 起点是开始时间的墙上时间 (当 UTC)。
    set: RRuleSet,
    tz: TimeZone,
    dtstart: ZonedDateTime,
    until: Option<ZonedDateTime>,
    /// 0 表示不限次数。
    count: u64,
}

impl Recurrence {
    /// 按事件开始时间建规则。农历等非公历 rscale 无法用公历规则展开, 返回 `None`
    /// 按不重复处理, 而不是算出错误的日期; 规则本身无效时同样返回 `None`。
    pub(super) fn new(rule: &RecurrenceRule, start: &ZonedDateTime) -> Option<Self> {
        let freq = frequency(&rule.frequency)?;
        if !rule.rscale.is_empty() && !rule.rscale.eq_ignore_ascii_case("gregorian") {
            return None;
        }
        let by_month: Vec<i64> = rule
            .by_month
            .iter()
            .filter_map(|m| m.strip_suffix('L').unwrap_or(m).parse().ok())
            .collect();
        if !within_go_bounds(rule, &by_month) {
            return None;
        }

        let interval = u16::try_from(rule.interval.max(1)).ok()?;
        let mut r = RRule::new(freq).interval(interval);
        if let Some(wk) = weekday(&rule.first_day_of_week) {
            r = r.week_start(wk);
        }
        let by_day = rule
            .by_day
            .iter()
            .filter_map(|d| {
                let wd = weekday(&d.day)?;
                Some(if d.nth_of_period == 0 {
                    Some(NWeekday::Every(wd))
                } else {
                    i16::try_from(d.nth_of_period)
                        .ok()
                        .map(|n| NWeekday::Nth(n, wd))
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let months = by_month
            .iter()
            .map(|m| u8::try_from(*m).ok().and_then(|m| Month::try_from(m).ok()))
            .collect::<Option<Vec<_>>>()?;
        r = r
            .by_weekday(by_day)
            .by_month(&months)
            .by_month_day(narrow(&rule.by_month_day)?)
            .by_year_day(narrow(&rule.by_year_day)?)
            .by_week_no(narrow(&rule.by_week_no)?)
            .by_hour(narrow(&rule.by_hour)?)
            .by_minute(narrow(&rule.by_minute)?)
            .by_second(narrow(&rule.by_second)?)
            .by_set_pos(narrow(&rule.by_set_position)?);

        // rrule-go 把开始时间截到整秒。
        let dtstart = truncate_to_second(start)?;
        let set = r.build(wall_as_utc(dtstart.datetime())?).ok()?.limit();

        let tz = start.time_zone().clone();
        let until = if rule.until.is_empty() {
            None
        } else {
            parse_local_in(&rule.until, &tz)
                .ok()
                .and_then(|u| truncate_to_second(&u))
        };
        Some(Self {
            set,
            tz,
            dtstart,
            until,
            count: u64::try_from(rule.count).unwrap_or(0),
        })
    }

    /// 有 until 或 count, 能算出全部发生次。
    pub(super) fn bounded(&self) -> bool {
        self.count > 0 || self.until.is_some()
    }

    /// 全部发生次 (rrule-go `All`); 只对 [`Self::bounded`] 的规则调用。
    pub(super) fn all(&self) -> Vec<ZonedDateTime> {
        self.iter().collect()
    }

    /// [after, before] 内的发生次 (rrule-go `Between(after, before, true)`):
    /// 依次取, 遇到晚于 `before` 的即停止。
    pub(super) fn between(&self, after: Timestamp, before: Timestamp) -> Vec<ZonedDateTime> {
        self.iter()
            .take_while(|t| t.timestamp() <= before)
            .filter(|t| t.timestamp() >= after)
            .collect()
    }

    fn iter(&self) -> impl Iterator<Item = ZonedDateTime> + '_ {
        let mut emitted: u64 = 0;
        (&self.set)
            .into_iter()
            .map_while(|wall| {
                let naive = wall.naive_utc();
                let dt = DateTime::new(
                    i16::try_from(chrono::Datelike::year(&naive)).ok()?,
                    i8::try_from(chrono::Datelike::month(&naive)).ok()?,
                    i8::try_from(chrono::Datelike::day(&naive)).ok()?,
                    i8::try_from(chrono::Timelike::hour(&naive)).ok()?,
                    i8::try_from(chrono::Timelike::minute(&naive)).ok()?,
                    i8::try_from(chrono::Timelike::second(&naive)).ok()?,
                    0,
                )
                .ok()?;
                go_date(dt, &self.tz)
            })
            .take_while(|t| self.until.as_ref().is_none_or(|u| t <= u))
            .filter(|t| *t >= self.dtstart)
            .take_while(move |_| {
                if self.count == 0 {
                    return true;
                }
                emitted += 1;
                emitted <= self.count
            })
    }
}

fn frequency(s: &str) -> Option<Frequency> {
    Some(match s.to_lowercase().as_str() {
        "yearly" => Frequency::Yearly,
        "monthly" => Frequency::Monthly,
        "weekly" => Frequency::Weekly,
        "daily" => Frequency::Daily,
        "hourly" => Frequency::Hourly,
        "minutely" => Frequency::Minutely,
        "secondly" => Frequency::Secondly,
        _ => return None,
    })
}

fn weekday(s: &str) -> Option<Weekday> {
    Some(match s.to_lowercase().as_str() {
        "mo" => Weekday::Mon,
        "tu" => Weekday::Tue,
        "we" => Weekday::Wed,
        "th" => Weekday::Thu,
        "fr" => Weekday::Fri,
        "sa" => Weekday::Sat,
        "su" => Weekday::Sun,
        _ => return None,
    })
}

/// rrule-go `validateBounds`: 超出范围的规则整条无效。
fn within_go_bounds(rule: &RecurrenceRule, by_month: &[i64]) -> bool {
    let check = |values: &[i64], lo: i64, hi: i64, plus_minus: bool| {
        values
            .iter()
            .all(|&v| (lo..=hi).contains(&v) || (plus_minus && (-hi..=-lo).contains(&v)))
    };
    check(&rule.by_second, 0, 59, false)
        && check(&rule.by_minute, 0, 59, false)
        && check(&rule.by_hour, 0, 23, false)
        && check(&rule.by_month_day, 1, 31, true)
        && check(&rule.by_year_day, 1, 366, true)
        && check(&rule.by_week_no, 1, 53, true)
        && check(by_month, 1, 12, false)
        && check(&rule.by_set_position, 1, 366, true)
        && rule
            .by_day
            .iter()
            .all(|d| (-53..=53).contains(&d.nth_of_period))
        && rule.interval >= 0
}

/// 范围已由 [`within_go_bounds`] 检查过, 这里只做类型转换。
fn narrow<T: TryFrom<i64>>(values: &[i64]) -> Option<Vec<T>> {
    values.iter().map(|v| T::try_from(*v).ok()).collect()
}

fn truncate_to_second(t: &ZonedDateTime) -> Option<ZonedDateTime> {
    let ts = Timestamp::from_second(t.timestamp().as_second()).ok()?;
    Some(ts.to_zoned_datetime(t.time_zone().clone()))
}

fn wall_as_utc(dt: DateTime) -> Option<chrono::DateTime<Tz>> {
    let naive = NaiveDate::from_ymd_opt(
        i32::from(dt.year()),
        u32::try_from(dt.month()).ok()?,
        u32::try_from(dt.day()).ok()?,
    )?
    .and_hms_opt(
        u32::try_from(dt.hour()).ok()?,
        u32::try_from(dt.minute()).ok()?,
        u32::try_from(dt.second()).ok()?,
    )?;
    Some(Tz::UTC.from_utc_datetime(&naive))
}
